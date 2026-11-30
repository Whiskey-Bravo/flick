/** What a report says and the GitHub link that carries it (pure, tested). */

export type Kind = "problem" | "idea";

/** What Rust gives the Report page (`report_details`). */
export type Details = {
  version: string;
  windows: string;
  settings: [string, string][];
  events: string[];
  searches: string[];
  crashed: boolean;
};

export type Draft = {
  kind: Kind;
  happened: string;
  expected: string;
  idea: string;
  includeSearches: boolean;
  /** Indexes into `Details.events` / `Details.searches` the friend removed. */
  removedEvents: Set<number>;
  removedSearches: Set<number>;
};

export const ISSUE_BASE = "https://github.com/Whiskey-Bravo/flick/issues/new?";
/** The longest link Flick opens; longer reports send the log by clipboard. */
export const MAX_URL = 7500;
export const PASTE_NOTE = "Paste the log here (it's on your clipboard)";
const CRASH_NOTE = "Flick closed unexpectedly before this report (the crash is in the events).";

/** The first non-empty line of what they wrote, at most 80 characters. */
export function issueTitle(d: Draft): string {
  const text = d.kind === "idea" ? d.idea : d.happened;
  const first = text
    .split(/\r?\n/)
    .map((l) => l.trim())
    .find((l) => l !== "");
  if (!first) return d.kind === "idea" ? "Idea" : "Problem report";
  return [...first].slice(0, 80).join("");
}

const kept = (lines: string[], removed: Set<number>): string[] => lines.filter((_, i) => !removed.has(i));

/** The form fields, by the ids of `.github/ISSUE_TEMPLATE/*.yml`. */
export function issueFields(d: Draft, details: Details): Record<string, string> {
  if (d.kind === "idea") return { idea: d.idea.trim(), version: details.version };
  const lines = [
    `Flick ${details.version}`,
    details.windows,
    ...details.settings.map(([k, v]) => `${k}: ${v}`),
  ];
  if (details.crashed) lines.push(CRASH_NOTE);
  const fields: Record<string, string> = {
    what: d.happened.trim(),
    expected: d.expected.trim(),
    details: lines.join("\n"),
    events: kept(details.events, d.removedEvents).join("\n"),
  };
  if (d.includeSearches) fields.searches = kept(details.searches, d.removedSearches).join("\n");
  return fields;
}

const HEADINGS: Record<string, string> = {
  what: "What happened",
  expected: "What I expected",
  details: "Details",
  events: "Recent events",
  searches: "Last searches",
  idea: "Idea",
  version: "Flick version",
};

/** The whole report as Markdown: the preview, and what goes to the clipboard. */
export function fullText(d: Draft, details: Details): string {
  const fields = issueFields(d, details);
  const parts = [`# ${issueTitle(d)}`];
  for (const [id, value] of Object.entries(fields)) {
    const block = id === "events" || id === "searches" || id === "details";
    parts.push(`## ${HEADINGS[id] ?? id}\n\n${block ? "```\n" + value + "\n```" : value || "_(empty)_"}`);
  }
  return parts.join("\n\n") + "\n";
}

function link(d: Draft, fields: Record<string, string>): string {
  const params = new URLSearchParams();
  params.set("template", d.kind === "idea" ? "idea.yml" : "bug.yml");
  params.set("title", issueTitle(d));
  for (const [id, value] of Object.entries(fields)) params.set(id, value);
  // URLSearchParams writes spaces as `+`, which GitHub reads back as spaces.
  return ISSUE_BASE + params.toString();
}

/** The pre-filled new-issue link; a log too long for it is replaced by a note. */
export function issueUrl(d: Draft, details: Details, max = MAX_URL): string {
  const fields = issueFields(d, details);
  const full = link(d, fields);
  if (full.length <= max || fields.events === undefined) return full;
  return link(d, { ...fields, events: PASTE_NOTE });
}
