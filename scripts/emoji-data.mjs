// Builds src-tauri/data/emoji.tsv from Unicode's emoji-test.txt and the CLDR
// English and German emoji names. Run once when updating the list:
//
//   node scripts/emoji-data.mjs <emoji-test.txt> <cldr folder> > src-tauri/data/emoji.tsv
//
// <cldr folder> holds annotations/{en,de}.xml and annotationsDerived/{en,de}.xml
// from https://github.com/unicode-org/cldr (common/). Only emoji up to
// MAX_VERSION are kept: newer ones show as empty boxes in Windows' emoji font.
// Skin-tone variants are left out; Flick adds the tone the user picked to the
// emoji marked tone-able.
//
// Output, one emoji per line, tab-separated:
//   emoji, English name, English keywords, German name, German keywords, tone-able (1/0)
// Keywords are lower case and space-separated; words already in the name are dropped.

import { readFileSync } from "node:fs";
import { join } from "node:path";

const MAX_VERSION = 15.1;
const MAX_KEYWORDS = 6;
const [testFile, cldr] = process.argv.slice(2);
if (!testFile || !cldr) {
  console.error("usage: node scripts/emoji-data.mjs <emoji-test.txt> <cldr folder>");
  process.exit(1);
}

const strip = (s) => s.replace(/️/g, "");
const unescape = (s) =>
  s.replace(/&amp;/g, "&").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&apos;/g, "'");

/** cp (without FE0F) -> { name, keywords[] } from one CLDR file. */
function annotations(file, into = new Map()) {
  const xml = readFileSync(file, "utf8");
  for (const m of xml.matchAll(/<annotation cp="([^"]+)"( type="tts")?>([^<]*)<\/annotation>/g)) {
    const cp = strip(unescape(m[1]));
    const entry = into.get(cp) ?? { name: "", keywords: [] };
    const text = unescape(m[3]).trim();
    if (m[2]) entry.name = text;
    else entry.keywords = text.split("|").map((k) => k.trim()).filter(Boolean);
    into.set(cp, entry);
  }
  return into;
}

function names(lang) {
  const map = annotations(join(cldr, "annotations", `${lang}.xml`));
  return annotations(join(cldr, "annotationsDerived", `${lang}.xml`), map);
}

const en = names("en");
const de = names("de");

const lines = readFileSync(testFile, "utf8").split(/\r?\n/);
const header = lines.find((l) => l.startsWith("# Version:")) ?? "";
const TONES = ["\u{1F3FB}", "\u{1F3FC}", "\u{1F3FD}", "\u{1F3FE}", "\u{1F3FF}"];

const all = new Set();
const kept = [];
let group = "";
for (const line of lines) {
  const g = line.match(/^# group: (.*)$/);
  if (g) group = g[1];
  const m = line.match(/^([0-9A-F ]+?)\s*; fully-qualified\s*# (\S+) E(\d+\.\d+) (.*)$/);
  if (!m) continue;
  const emoji = String.fromCodePoint(...m[1].split(" ").map((h) => parseInt(h, 16)));
  all.add(strip(emoji));
  if (group === "Component" || Number(m[3]) > MAX_VERSION) continue;
  if (TONES.some((t) => emoji.includes(t))) continue;
  kept.push({ emoji, testName: m[4] });
}

/** The emoji with a tone after its first character, without selectors: `apply_tone`'s result with its FE0F taken out, for looking it up in `all`. */
function toned(emoji, tone) {
  const [first, ...rest] = [...strip(emoji)];
  return first + tone + rest.join("");
}

const clean = (s) => s.replace(/[\t\r\n]/g, " ").trim();
function keywords(entry, name) {
  const inName = new Set(name.toLowerCase().split(/[\s:,-]+/));
  const out = [];
  for (const k of entry?.keywords ?? []) {
    const low = clean(k.toLowerCase());
    if (!low || low.split(/[\s:,-]+/).every((w) => inName.has(w)) || out.includes(low)) continue;
    out.push(low);
    if (out.length === MAX_KEYWORDS) break;
  }
  return out.join(" ");
}

const out = [`# ${header.slice(2)} (Unicode emoji-test.txt) and CLDR annotations; up to Emoji ${MAX_VERSION}. Unicode License v3.`];
for (const { emoji, testName } of kept) {
  const key = strip(emoji);
  const e = en.get(key);
  const d = de.get(key);
  const enName = clean(e?.name || testName);
  const deName = clean(d?.name || enName);
  const tone = all.has(toned(emoji, TONES[0])) ? "1" : "0";
  out.push([emoji, enName, keywords(e, enName), deName, keywords(d, deName), tone].join("\t"));
}
process.stdout.write(out.join("\n") + "\n");
