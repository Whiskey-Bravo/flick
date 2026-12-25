//! `music` / `playing` / `song`: what Windows' media flyout shows (song,
//! artist, player), then Play/Pause, Next and Previous for that player. The
//! session is read on a [`Loader`] thread; with none, the rows press the
//! media keys instead.

use std::sync::Arc;

use crate::controls::MediaKey;
use crate::dirs::{Load, Loader, ReadError, FRESH, SLOW};
use crate::media_session::{Action, Session, Sessions};
use crate::provider::{HelpLine, Modifier, Outcome, Provider, Query, ResultItem};
use crate::providers::path::score_in_order;

const NAME: &str = "nowplaying";
const ICON: &str = "builtin:music";
/// The whole text (any case) that shows the rows. Never claimed, so an app
/// or folder called Music still shows next to them.
pub const WORDS: [&str; 4] = ["music", "playing", "song", "now playing"];
const KEY: &str = "session";
const NOTHING: &str = "Nothing reports what's playing \u{2014} Enter sends the media key";

/// Presses a media key (the fallback when no session answers).
pub type PressKey = Arc<dyn Fn(MediaKey) -> Result<(), String> + Send + Sync>;

pub struct NowPlayingProvider {
    loader: Arc<Loader<Option<Session>>>,
    sessions: Arc<dyn Sessions>,
    press: PressKey,
}

/// `Spotify` for `Spotify.exe`, `ZuneMusic` for `Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic`.
pub fn app_name(id: &str) -> String {
    let id = id.rsplit('!').next().unwrap_or(id);
    let id = match id.len().checked_sub(4).and_then(|at| id.split_at_checked(at)) {
        Some((name, end)) if !name.is_empty() && end.eq_ignore_ascii_case(".exe") => name,
        _ => id,
    };
    id.rsplit('.').next().unwrap_or(id).to_string()
}

/// `Song — Artist`, or whichever of the two there is.
fn song_line(s: &Session) -> String {
    match (s.title.trim(), s.artist.trim()) {
        ("", "") => "Unknown song".into(),
        (t, "") => t.into(),
        ("", a) => a.into(),
        (t, a) => format!("{t} \u{2014} {a}"),
    }
}

fn row(id: &str, title: String, subtitle: String) -> ResultItem {
    ResultItem { id: id.into(), provider: NAME, title, subtitle, icon: ICON.into(), ..Default::default() }
}

fn controls(subtitle: &str, play_title: &str) -> Vec<ResultItem> {
    vec![
        row("media:play", play_title.into(), subtitle.into()),
        row("media:next", "Next".into(), subtitle.into()),
        row("media:prev", "Previous".into(), subtitle.into()),
    ]
}

impl NowPlayingProvider {
    pub fn new(sessions: Arc<dyn Sessions>, press: PressKey, on_ready: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { loader: Loader::new(on_ready, FRESH, SLOW), sessions, press }
    }

    /// Forgets the session read (the bar hid).
    pub fn forget(&self) {
        self.loader.clear();
    }

    fn rows(&self) -> Vec<ResultItem> {
        let sessions = Arc::clone(&self.sessions);
        match self.loader.get(KEY, move || sessions.current().map_err(|_| ReadError::Denied)) {
            Load::Pending => vec![row("inert:", "Looking for what's playing\u{2026}".into(), String::new())],
            Load::Ready(s) => match s.as_ref() {
                Some(s) => {
                    let player = app_name(&s.app);
                    let (state, toggle) = if s.playing { ("Playing", "Pause") } else { ("Paused", "Play") };
                    let about = if player.is_empty() { state.to_string() } else { format!("{state} in {player}") };
                    let mut rows = vec![row("media:play", song_line(s), format!("{about} \u{2014} Enter: {}", toggle.to_lowercase()))];
                    rows.extend(controls(&about, toggle).into_iter().skip(1));
                    rows
                }
                None => controls(NOTHING, "Play / pause"),
            },
            Load::NotFound | Load::Denied | Load::Slow => controls(NOTHING, "Play / pause"),
        }
    }
}

impl Provider for NowPlayingProvider {
    fn name(&self) -> &'static str {
        NAME
    }

    /// Memory only; the session is read on a loader thread.
    fn query(&self, q: &Query) -> Vec<ResultItem> {
        let text = q.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !WORDS.iter().any(|w| w.eq_ignore_ascii_case(&text)) {
            return vec![];
        }
        let mut rows = self.rows();
        score_in_order(&mut rows);
        rows
    }

    /// Sends the action to the player; with no session, presses the media key.
    fn activate(&self, id: &str, _modifier: Modifier) -> Result<Outcome, String> {
        let (action, key) = match id {
            "media:play" => (Action::PlayPause, MediaKey::PlayPause),
            "media:next" => (Action::Next, MediaKey::Next),
            "media:prev" => (Action::Previous, MediaKey::Previous),
            _ => return Ok(Outcome::Keep),
        };
        // What plays changes: read it again next time.
        self.loader.clear();
        if !matches!(self.sessions.send(action), Ok(true)) {
            (self.press)(key)?;
        }
        Ok(Outcome::Hide)
    }

    fn rank_key(&self, _id: &str) -> Option<String> {
        None
    }

    fn item(&self, _id: &str) -> Option<ResultItem> {
        None
    }

    fn help(&self) -> Vec<HelpLine> {
        vec![HelpLine {
            example: "music / playing".into(),
            about: "what's playing, with play/pause, next and previous".into(),
            fill: "music".into(),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_session::testing::FakeSessions;
    use std::sync::mpsc::{channel, Receiver};
    use std::sync::Mutex;
    use std::time::Duration;

    struct Rig {
        p: NowPlayingProvider,
        sessions: Arc<FakeSessions>,
        keys: Arc<Mutex<Vec<MediaKey>>>,
        ready: Receiver<()>,
    }

    fn rig(session: Option<Session>) -> Rig {
        let sessions = Arc::new(FakeSessions::default());
        *sessions.session.lock().unwrap() = session;
        let keys = Arc::new(Mutex::new(Vec::new()));
        let k = Arc::clone(&keys);
        let press: PressKey = Arc::new(move |key| {
            k.lock().unwrap().push(key);
            Ok(())
        });
        let (tx, ready) = channel();
        let tx = Mutex::new(tx);
        let on_ready = Arc::new(move || {
            let _ = tx.lock().unwrap().send(());
        });
        Rig { p: NowPlayingProvider::new(sessions.clone(), press, on_ready), sessions, keys, ready }
    }

    /// The rows once the session has been read.
    fn rows(g: &Rig, text: &str) -> Vec<ResultItem> {
        let q = Query { text: text.into(), scope: None };
        let first = g.p.query(&q);
        assert_eq!(first[0].title, "Looking for what's playing\u{2026}");
        g.ready.recv_timeout(Duration::from_secs(5)).unwrap();
        g.p.query(&q)
    }

    fn spotify(playing: bool) -> Session {
        Session { title: "Song 2".into(), artist: "Blur".into(), playing, app: "Spotify.exe".into() }
    }

    #[test]
    fn a_playing_session_shows_song_artist_and_player() {
        let g = rig(Some(spotify(true)));
        let r = rows(&g, "music");
        let got: Vec<(&str, &str, &str)> = r.iter().map(|r| (r.id.as_str(), r.title.as_str(), r.subtitle.as_str())).collect();
        assert_eq!(
            got,
            [
                ("media:play", "Song 2 \u{2014} Blur", "Playing in Spotify \u{2014} Enter: pause"),
                ("media:next", "Next", "Playing in Spotify"),
                ("media:prev", "Previous", "Playing in Spotify"),
            ]
        );
        assert!(r.iter().all(|r| r.icon == "builtin:music" && r.provider == "nowplaying"));
        assert!(r[0].score > r[1].score && r[1].score > r[2].score);
    }

    #[test]
    fn a_paused_session_offers_play() {
        let g = rig(Some(Session { artist: String::new(), app: "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic".into(), ..spotify(false) }));
        let r = rows(&g, "Playing");
        assert_eq!(r[0].title, "Song 2");
        assert_eq!(r[0].subtitle, "Paused in ZuneMusic \u{2014} Enter: play");
        assert_eq!(r[1].subtitle, "Paused in ZuneMusic");
    }

    #[test]
    fn enter_goes_to_the_session() {
        let g = rig(Some(spotify(true)));
        for (id, action) in [("media:play", Action::PlayPause), ("media:next", Action::Next), ("media:prev", Action::Previous)] {
            assert_eq!(g.p.activate(id, Modifier::None), Ok(Outcome::Hide));
            assert_eq!(g.sessions.sent.lock().unwrap().last(), Some(&action));
        }
        assert!(g.keys.lock().unwrap().is_empty());
        assert_eq!(g.p.activate("inert:", Modifier::None), Ok(Outcome::Keep));
    }

    #[test]
    fn no_session_falls_back_to_media_keys() {
        let g = rig(None);
        let r = rows(&g, "song");
        let titles: Vec<&str> = r.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["Play / pause", "Next", "Previous"]);
        assert!(r.iter().all(|r| r.subtitle == NOTHING));
        for id in ["media:play", "media:next", "media:prev"] {
            assert_eq!(g.p.activate(id, Modifier::None), Ok(Outcome::Hide));
        }
        assert_eq!(*g.keys.lock().unwrap(), [MediaKey::PlayPause, MediaKey::Next, MediaKey::Previous]);
        assert!(g.sessions.sent.lock().unwrap().is_empty());
    }

    #[test]
    fn the_rows_join_other_results_for_the_whole_word_only() {
        let g = rig(None);
        // Never claimed: an app or folder called Music still shows.
        for word in ["music", "MUSIC", " playing ", "song", "now  playing", "next song"] {
            assert!(!g.p.claims(word), "{word}");
        }
        for no in ["next song", "music video", "songs", "play", ""] {
            assert!(g.p.query(&Query { text: no.into(), scope: None }).is_empty(), "{no}");
        }
        assert_eq!(rows(&g, " Now  playing ").len(), 3);
    }

    #[test]
    fn app_names_read_plainly() {
        assert_eq!(app_name("Spotify.exe"), "Spotify");
        assert_eq!(app_name("SPOTIFY.EXE"), "SPOTIFY");
        assert_eq!(app_name("MSEdge"), "MSEdge");
        assert_eq!(app_name("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"), "ZuneMusic");
        assert_eq!(app_name(""), "");
        assert_eq!(app_name("M\u{fc}sik"), "M\u{fc}sik");
    }
}
