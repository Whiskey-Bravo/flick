//! Text tools: `json`, `upper`, `snake`, `b64`, `url decode`, `count`… on the
//! clipboard text, or on text typed after the word (`upper hello`). One row
//! shows the result; Enter pastes it into the app the bar came from, Ctrl+Enter
//! only copies. Nothing is logged or learned: the text may be private. The
//! clipboard is read on a [`Loader`] thread, as `hash` does.

use std::sync::Arc;

use crate::clipboard::{Clipboard, ClipboardText};
use crate::dirs::{one_line, Load, Loader, ReadError, NEVER_STALE, SLOW};
use crate::engine::NewestQuery;
use crate::paste::Sequence;
use crate::provider::{HelpLine, Modifier, Outcome, Provider, Query, ResultItem, Then};

const NAME: &str = "texttools";
const TOP_SCORE: u32 = 1000;
const RESULT_ID: &str = "result";
const ICON: &str = "builtin:calc";
const PREVIEW: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Json,
    JsonMin,
    Upper,
    Lower,
    Title,
    Snake,
    Camel,
    Kebab,
    B64,
    B64Decode,
    Url,
    UrlDecode,
    Trim,
    Count,
}

/// The words, longest first so `json min` wins over `json`.
const WORDS: [(&str, Tool); 14] = [
    ("json min", Tool::JsonMin),
    ("b64 decode", Tool::B64Decode),
    ("url decode", Tool::UrlDecode),
    ("json", Tool::Json),
    ("upper", Tool::Upper),
    ("lower", Tool::Lower),
    ("title", Tool::Title),
    ("snake", Tool::Snake),
    ("camel", Tool::Camel),
    ("kebab", Tool::Kebab),
    ("b64", Tool::B64),
    ("url", Tool::Url),
    ("trim", Tool::Trim),
    ("count", Tool::Count),
];

impl Tool {
    fn label(self) -> &'static str {
        match self {
            Tool::Json => "Formatted JSON",
            Tool::JsonMin => "Minified JSON",
            Tool::Upper => "Upper case",
            Tool::Lower => "Lower case",
            Tool::Title => "Title Case",
            Tool::Snake => "snake_case",
            Tool::Camel => "camelCase",
            Tool::Kebab => "kebab-case",
            Tool::B64 => "Base64",
            Tool::B64Decode => "Decoded Base64",
            Tool::Url => "URL-encoded",
            Tool::UrlDecode => "URL-decoded",
            Tool::Trim => "Trimmed",
            Tool::Count => "Count",
        }
    }
}

/// What was typed: a tool and, after it, the text to use (`None`: the clipboard).
/// The word must stand alone or be followed by a space; case is ignored.
pub fn parse(text: &str) -> Option<(Tool, Option<String>)> {
    let lower = text.to_lowercase();
    for (word, tool) in WORDS {
        if lower == word {
            return Some((tool, None));
        }
        if lower.starts_with(word) && lower[word.len()..].starts_with(' ') && text.is_char_boundary(word.len()) {
            let rest = text[word.len() + 1..].trim();
            return Some((tool, (!rest.is_empty()).then(|| rest.to_string())));
        }
    }
    None
}

/// The tool's result for `text`, or why there is none.
pub fn apply(tool: Tool, text: &str) -> Result<String, String> {
    match tool {
        Tool::Json => json(text, true),
        Tool::JsonMin => json(text, false),
        Tool::Upper => Ok(text.to_uppercase()),
        Tool::Lower => Ok(text.to_lowercase()),
        Tool::Title => Ok(title(text)),
        Tool::Snake => Ok(words(text).iter().map(|w| w.to_lowercase()).collect::<Vec<_>>().join("_")),
        Tool::Kebab => Ok(words(text).iter().map(|w| w.to_lowercase()).collect::<Vec<_>>().join("-")),
        Tool::Camel => Ok(words(text)
            .iter()
            .enumerate()
            .map(|(i, w)| if i == 0 { w.to_lowercase() } else { capitalised(w) })
            .collect()),
        Tool::B64 => Ok(b64_encode(text.as_bytes())),
        Tool::B64Decode => {
            let bytes = b64_decode(text).ok_or("Not valid Base64")?;
            String::from_utf8(bytes).map_err(|_| "Decodes to something that isn't text".to_string())
        }
        Tool::Url => Ok(url_encode(text)),
        Tool::UrlDecode => url_decode(text),
        Tool::Trim => Ok(text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim().to_string()),
        Tool::Count => Ok(count(text)),
    }
}

/// Re-indents (or squeezes) valid JSON, keeping its keys in their order.
fn json(text: &str, pretty: bool) -> Result<String, String> {
    if serde_json::from_str::<serde::de::IgnoredAny>(text).is_err() {
        return Err("Not valid JSON".into());
    }
    let mut out = String::with_capacity(text.len() * 2);
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut chars = text.chars().peekable();
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        out.push_str(&"  ".repeat(depth));
    };
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            c if c.is_whitespace() => {}
            '{' | '[' => {
                out.push(c);
                // An empty object or array stays on one line.
                while chars.peek().is_some_and(|n| n.is_whitespace()) {
                    chars.next();
                }
                if chars.peek().is_some_and(|&n| n == '}' || n == ']') {
                    out.push(chars.next().unwrap_or(' '));
                } else {
                    depth += 1;
                    if pretty {
                        newline(&mut out, depth);
                    }
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                if pretty {
                    newline(&mut out, depth);
                }
                out.push(c);
            }
            ',' => {
                out.push(c);
                if pretty {
                    newline(&mut out, depth);
                }
            }
            ':' => out.push_str(if pretty { ": " } else { ":" }),
            c => out.push(c),
        }
    }
    Ok(out)
}

/// Each word with a capital first letter and the rest in lower case; the
/// spaces between words are kept.
fn title(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = true;
    for c in text.chars() {
        if c.is_whitespace() {
            start = true;
            out.push(c);
        } else if start {
            out.extend(c.to_uppercase());
            start = false;
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect(),
        None => String::new(),
    }
}

/// The words of `text` for snake, camel and kebab case: split at anything
/// that isn't a letter or digit, and where a lower-case letter meets an
/// upper-case one (`fooBar` is two words).
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut prev_lower = false;
    for c in text.chars() {
        if !c.is_alphanumeric() {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower && !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        word.push(c);
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Standard or URL-safe Base64, padded or not; spaces and line breaks are skipped.
fn b64_decode(text: &str) -> Option<Vec<u8>> {
    let mut bits = 0u32;
    let mut count = 0u32;
    let mut out = Vec::new();
    let mut ended = false;
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace()) {
        if c == b'=' {
            ended = true;
            continue;
        }
        if ended {
            return None;
        }
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        bits = bits << 6 | v as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    // A single leftover character can't be the end of anything.
    (count < 6 && !out.is_empty() || text.trim().is_empty()).then_some(out)
}

/// Percent-encodes everything but letters, digits and `-_.~` (like
/// JavaScript's `encodeURIComponent`).
fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn url_decode(text: &str) -> Result<String, String> {
    let bad = || "Not valid URL encoding".to_string();
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3).ok_or_else(bad)?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| bad())?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "Decodes to something that isn't text".to_string())
}

fn count(text: &str) -> String {
    let plural = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    format!(
        "{}, {}, {}",
        plural(text.chars().count(), "character", "characters"),
        plural(text.split_whitespace().count(), "word", "words"),
        plural(text.lines().count(), "line", "lines"),
    )
}

pub struct TextToolsProvider {
    loader: Arc<Loader<Option<String>>>,
    source: Arc<dyn ClipboardText>,
    clipboard: Arc<dyn Clipboard>,
    sequence: Sequence,
    /// What Enter pastes for the newest query, and whether it may paste
    /// (`count` only copies). Memory only.
    result: NewestQuery<Option<(String, bool)>>,
}

impl TextToolsProvider {
    pub fn new(
        source: Arc<dyn ClipboardText>,
        clipboard: Arc<dyn Clipboard>,
        sequence: Sequence,
        on_ready: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self { loader: Loader::new(on_ready, NEVER_STALE, SLOW), source, clipboard, sequence, result: NewestQuery::new(None) }
    }

    /// Forgets the result and the clipboard text read (the bar hid).
    pub fn forget(&self) {
        self.loader.clear();
        self.result.reset(None);
    }

    fn row(&self, tool: Tool, text: &str, from_clipboard: bool) -> Vec<ResultItem> {
        match apply(tool, text) {
            Ok(out) => {
                let pastes = tool != Tool::Count;
                let of = if from_clipboard { " of the clipboard text" } else { "" };
                let keys = if pastes { "Enter pastes, Ctrl+Enter copies" } else { "Enter copies" };
                let title = if out.is_empty() { "(empty)".to_string() } else { one_line(&out, PREVIEW) };
                self.result.set(Some((out, pastes)));
                vec![ResultItem {
                    id: RESULT_ID.into(),
                    provider: NAME,
                    title,
                    subtitle: format!("{}{of} \u{2014} {keys}", tool.label()),
                    score: TOP_SCORE,
                    icon: ICON.into(),
                    top: true,
                    ..Default::default()
                }]
            }
            Err(why) => {
                self.result.set(None);
                vec![inert(&why)]
            }
        }
    }

    fn on_clipboard(&self, tool: Tool) -> Vec<ResultItem> {
        let source = Arc::clone(&self.source);
        match self.loader.get("clipboard", move || source.text().map_err(|_| ReadError::Denied)) {
            Load::Pending => vec![inert("Reading clipboard\u{2026}")],
            Load::Ready(text) => match text.as_deref() {
                Some(t) if !t.is_empty() => self.row(tool, t, true),
                _ => vec![inert("Nothing to work on \u{2014} copy some text or type it after the word")],
            },
            Load::NotFound | Load::Denied => {
                self.loader.clear();
                vec![inert("Can't read the clipboard")]
            }
            Load::Slow => vec![inert("Can't read the clipboard")],
        }
    }
}

fn inert(title: &str) -> ResultItem {
    ResultItem {
        id: format!("inert:{title}"),
        provider: NAME,
        title: title.to_string(),
        score: TOP_SCORE,
        icon: ICON.into(),
        top: true,
        ..Default::default()
    }
}

impl Provider for TextToolsProvider {
    fn name(&self) -> &'static str {
        NAME
    }

    /// Memory only; the clipboard is read on a loader thread.
    fn query(&self, q: &Query) -> Vec<ResultItem> {
        let Some((tool, typed)) = parse(&q.text) else {
            self.result.set(None);
            return vec![];
        };
        self.result.set(None);
        match typed {
            Some(text) => self.row(tool, &text, false),
            None => self.on_clipboard(tool),
        }
    }

    fn activate(&self, id: &str, modifier: Modifier) -> Result<Outcome, String> {
        if id != RESULT_ID {
            return Ok(Outcome::Keep);
        }
        let Some((text, pastes)) = self.result.with(Clone::clone) else { return Ok(Outcome::Keep) };
        // Read before the set: the paste waits for the clipboard to move on.
        let before = (self.sequence)();
        self.clipboard.set_text(&text)?;
        Ok(match modifier {
            Modifier::None if pastes => Outcome::HideThen { then: Then::Paste { before } },
            _ => Outcome::Hide,
        })
    }

    /// Never counted or learned: the text may be private.
    fn rank_key(&self, _id: &str) -> Option<String> {
        None
    }

    fn help(&self) -> Vec<HelpLine> {
        vec![
            HelpLine {
                example: "json / json min / upper / lower / title".into(),
                about: "change the clipboard text (or text typed after the word); Enter pastes it".into(),
                fill: "json".into(),
            },
            HelpLine {
                example: "snake / camel / kebab / trim / count".into(),
                about: "case styles, tidy spaces, or count characters, words and lines".into(),
                fill: "count".into(),
            },
            HelpLine {
                example: "b64 / b64 decode / url / url decode".into(),
                about: "Base64 and URL encoding".into(),
                fill: "b64".into(),
            },
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::{FakeClipboard, FakeText};
    use std::sync::mpsc::{self, Receiver};
    use std::sync::Mutex;

    struct Rig {
        p: TextToolsProvider,
        rx: Receiver<()>,
        clip: Arc<FakeClipboard>,
    }

    fn rig(clipboard_text: Option<&str>) -> Rig {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let clip = Arc::new(FakeClipboard::default());
        let p = TextToolsProvider::new(
            Arc::new(FakeText::new(clipboard_text)),
            clip.clone(),
            Arc::new(|| 7),
            Arc::new(move || {
                let _ = tx.lock().unwrap().send(());
            }),
        );
        Rig { p, rx, clip }
    }

    fn q(text: &str) -> Query {
        Query { text: text.into(), scope: None }
    }

    /// The rows once the clipboard has been read.
    fn read(r: &Rig, text: &str) -> Vec<ResultItem> {
        let first = r.p.query(&q(text));
        if first.first().is_some_and(|i| i.title.starts_with("Reading")) {
            r.rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            return r.p.query(&q(text));
        }
        first
    }

    #[test]
    fn the_words_alone_or_followed_by_text() {
        assert_eq!(parse("json"), Some((Tool::Json, None)));
        assert_eq!(parse("JSON min"), Some((Tool::JsonMin, None)));
        assert_eq!(parse("json min {}"), Some((Tool::JsonMin, Some("{}".into()))));
        assert_eq!(parse("upper Hello World"), Some((Tool::Upper, Some("Hello World".into()))));
        assert_eq!(parse("b64 decode aGk="), Some((Tool::B64Decode, Some("aGk=".into()))));
        assert_eq!(parse("url "), Some((Tool::Url, None)));
        for not in ["uppercase", "jsonx", "counter", "", "titles"] {
            assert_eq!(parse(not), None, "{not}");
        }
    }

    #[test]
    fn json_is_reindented_in_its_own_key_order() {
        let text = r#"{"z":1, "a":[1,2,{"s":"a, b: {c}"}],"e":{}, "q":"say \"hi\""}"#;
        assert_eq!(
            apply(Tool::Json, text).unwrap(),
            "{\n  \"z\": 1,\n  \"a\": [\n    1,\n    2,\n    {\n      \"s\": \"a, b: {c}\"\n    }\n  ],\n  \"e\": {},\n  \"q\": \"say \\\"hi\\\"\"\n}"
        );
        assert_eq!(apply(Tool::JsonMin, "{ \"a\" : [ 1 , 2 ] ,\n \"b\":[ ] }").unwrap(), r#"{"a":[1,2],"b":[]}"#);
        assert_eq!(apply(Tool::Json, "{oops"), Err("Not valid JSON".into()));
    }

    #[test]
    fn cases() {
        assert_eq!(apply(Tool::Upper, "straße").unwrap(), "STRASSE");
        assert_eq!(apply(Tool::Lower, "ÄBC").unwrap(), "äbc");
        assert_eq!(apply(Tool::Title, "hello  WORLD\nzweite zeile").unwrap(), "Hello  World\nZweite Zeile");
        assert_eq!(apply(Tool::Snake, "Hello World-fooBar 2x").unwrap(), "hello_world_foo_bar_2x");
        assert_eq!(apply(Tool::Kebab, "user_id Name").unwrap(), "user-id-name");
        assert_eq!(apply(Tool::Camel, "user id-name").unwrap(), "userIdName");
        assert_eq!(apply(Tool::Camel, "XMLHttp request").unwrap(), "xmlhttpRequest");
    }

    #[test]
    fn base64_round_trips() {
        for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("Grüße 😀", "R3LDvMOfZSDwn5iA")] {
            assert_eq!(apply(Tool::B64, plain).unwrap(), coded);
            assert_eq!(apply(Tool::B64Decode, coded).unwrap(), plain);
        }
        assert_eq!(apply(Tool::B64Decode, "Zm9v\r\nYmFy").unwrap(), "foobar");
        assert_eq!(apply(Tool::B64Decode, "Zm8").unwrap(), "fo", "no padding");
        assert_eq!(apply(Tool::B64Decode, "_-8").unwrap_err(), "Decodes to something that isn't text");
        assert_eq!(apply(Tool::B64Decode, "Zm9v!").unwrap_err(), "Not valid Base64");
        assert_eq!(apply(Tool::B64Decode, "Z").unwrap_err(), "Not valid Base64");
    }

    #[test]
    fn url_encoding_round_trips() {
        assert_eq!(apply(Tool::Url, "a b&c=ä/~").unwrap(), "a%20b%26c%3D%C3%A4%2F~");
        assert_eq!(apply(Tool::UrlDecode, "a%20b%26c%3D%C3%A4%2F~+").unwrap(), "a b&c=ä/~+");
        assert_eq!(apply(Tool::UrlDecode, "100%").unwrap_err(), "Not valid URL encoding");
        assert_eq!(apply(Tool::UrlDecode, "%zz").unwrap_err(), "Not valid URL encoding");
        assert_eq!(apply(Tool::UrlDecode, "%FF").unwrap_err(), "Decodes to something that isn't text");
    }

    #[test]
    fn trim_and_count() {
        assert_eq!(apply(Tool::Trim, "  \n  one  \ntwo\t\n\n").unwrap(), "one\ntwo");
        assert_eq!(apply(Tool::Count, "Hello wörld\nzwei").unwrap(), "16 characters, 3 words, 2 lines");
        assert_eq!(apply(Tool::Count, "a").unwrap(), "1 character, 1 word, 1 line");
    }

    #[test]
    fn typed_text_wins_and_enter_pastes_it() {
        let r = rig(Some("clipboard"));
        let rows = r.p.query(&q("upper hi there"));
        assert_eq!(rows[0].title, "HI THERE");
        assert_eq!(rows[0].subtitle, "Upper case \u{2014} Enter pastes, Ctrl+Enter copies");
        assert_eq!(r.p.activate(RESULT_ID, Modifier::None), Ok(Outcome::HideThen { then: Then::Paste { before: 7 } }));
        assert_eq!(r.p.activate(RESULT_ID, Modifier::Ctrl), Ok(Outcome::Hide));
        assert_eq!(*r.clip.0.lock().unwrap(), ["HI THERE", "HI THERE"]);
    }

    #[test]
    fn the_clipboard_text_is_used_when_nothing_is_typed() {
        let r = rig(Some(r#"{"b":1,"a":2}"#));
        let rows = read(&r, "json min");
        assert_eq!(rows[0].title, r#"{"b":1,"a":2}"#);
        assert_eq!(rows[0].subtitle, "Minified JSON of the clipboard text \u{2014} Enter pastes, Ctrl+Enter copies");
        let rows = read(&r, "json");
        assert_eq!(rows[0].title, "{\u{23ce}  \"b\": 1,\u{23ce}  \"a\": 2\u{23ce}}");
    }

    #[test]
    fn count_only_copies() {
        let r = rig(None);
        let rows = r.p.query(&q("count one two"));
        assert_eq!(rows[0].title, "7 characters, 2 words, 1 line");
        assert_eq!(rows[0].subtitle, "Count \u{2014} Enter copies");
        assert_eq!(r.p.activate(RESULT_ID, Modifier::None), Ok(Outcome::Hide));
    }

    #[test]
    fn bad_input_gives_an_inert_row_that_does_nothing() {
        let r = rig(None);
        let rows = r.p.query(&q("json {nope"));
        assert_eq!(rows[0].title, "Not valid JSON");
        assert_eq!(r.p.activate(&rows[0].id, Modifier::None), Ok(Outcome::Keep));
        assert_eq!(r.p.activate(RESULT_ID, Modifier::None), Ok(Outcome::Keep));
        assert!(r.clip.0.lock().unwrap().is_empty());
    }

    #[test]
    fn an_empty_clipboard_says_what_to_do() {
        let r = rig(None);
        let rows = read(&r, "upper");
        assert_eq!(rows[0].title, "Nothing to work on \u{2014} copy some text or type it after the word");
    }

    #[test]
    fn other_text_gives_nothing_and_forgets_the_result() {
        let r = rig(None);
        r.p.query(&q("upper x"));
        assert!(r.p.query(&q("notepad")).is_empty());
        assert_eq!(r.p.activate(RESULT_ID, Modifier::None), Ok(Outcome::Keep));
    }
}
