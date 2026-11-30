import { describe, expect, it } from "vitest";
import bugYml from "../../.github/ISSUE_TEMPLATE/bug.yml?raw";
import ideaYml from "../../.github/ISSUE_TEMPLATE/idea.yml?raw";
import { ISSUE_BASE, PASTE_NOTE, fullText, issueFields, issueTitle, issueUrl, linkCut, type Details, type Draft } from "./reportText";

const details: Details = {
  version: "0.16.2",
  windows: "Windows 11 build 26300",
  settings: [
    ["theme", "dark"],
    ["win_key", "on"],
  ],
  events: ["2026-11-30 10:00:00 start Flick 0.16.2 started", "2026-11-30 10:01:00 error apps: open failed: File not found"],
  searches: ["cmd", "docker"],
  crashed: false,
};

const draft = (over: Partial<Draft> = {}): Draft => ({
  kind: "problem",
  happened: "",
  expected: "",
  idea: "",
  includeSearches: false,
  removedEvents: new Set(),
  removedSearches: new Set(),
  ...over,
});

describe("report text", () => {
  it("titles come from the first line, cut to 80, with a fallback", () => {
    expect(issueTitle(draft({ happened: "\n  cmd shows Git CMD first\nmore" }))).toBe("cmd shows Git CMD first");
    expect(issueTitle(draft({ happened: "x".repeat(100) }))).toHaveLength(80);
    expect(issueTitle(draft())).toBe("Problem report");
    expect(issueTitle(draft({ kind: "idea" }))).toBe("Idea");
    expect(issueTitle(draft({ kind: "idea", idea: "Emoji picker" }))).toBe("Emoji picker");
  });

  it("a problem carries details and events, searches only when ticked", () => {
    const f = issueFields(draft({ happened: "a", expected: "b" }), details);
    expect(f.what).toBe("a");
    expect(f.expected).toBe("b");
    expect(f.details).toContain("Flick 0.16.2");
    expect(f.details).toContain("Windows 11 build 26300");
    expect(f.details).toContain("theme: dark");
    expect(f.events).toContain("apps: open failed");
    expect(f.searches).toBeUndefined();
    expect(issueFields(draft({ includeSearches: true }), details).searches).toBe("cmd\ndocker");
  });

  it("removed lines are gone", () => {
    const f = issueFields(draft({ includeSearches: true, removedEvents: new Set([1]), removedSearches: new Set([0]) }), details);
    expect(f.events).not.toContain("File not found");
    expect(f.events).toContain("started");
    expect(f.searches).toBe("docker");
  });

  it("an idea has no technical details", () => {
    const f = issueFields(draft({ kind: "idea", idea: "Emoji", includeSearches: true }), details);
    expect(f).toEqual({ idea: "Emoji", version: "0.16.2" });
    expect(fullText(draft({ kind: "idea", idea: "Emoji" }), details)).not.toContain("start Flick");
  });

  it("the full text holds every field, and a crash is called out", () => {
    const text = fullText(draft({ happened: "a" }), { ...details, crashed: true });
    for (const part of ["a", "Windows 11 build 26300", "apps: open failed", "Flick closed unexpectedly"]) {
      expect(text).toContain(part);
    }
  });

  it("special characters survive the link", () => {
    const happened = "a & b # c % d\nzweite Zeile Ä 😀 + = ?";
    const url = new URL(issueUrl(draft({ happened }), details));
    expect(url.href.startsWith(ISSUE_BASE)).toBe(true);
    expect(url.searchParams.get("template")).toBe("bug.yml");
    expect(url.searchParams.get("what")).toBe(happened);
    expect(url.searchParams.get("title")).toBe("a & b # c % d");
    expect(new URL(issueUrl(draft({ kind: "idea", idea: "x" }), details)).searchParams.get("template")).toBe("idea.yml");
  });

  it("a long log is cut from the link, which stays short", () => {
    const long = { ...details, events: Array.from({ length: 500 }, (_, i) => `2026-11-30 10:00:00 action apps: open ${i}`) };
    const url = issueUrl(draft({ happened: "a" }), long);
    expect(url.length).toBeLessThanOrEqual(7500);
    expect(new URL(url).searchParams.get("events")).toBe(PASTE_NOTE);
    expect(new URL(issueUrl(draft({ happened: "a" }), details)).searchParams.get("events")).toContain("started");
    expect(linkCut(draft({ happened: "a" }), long)).toBe(true);
    expect(linkCut(draft({ happened: "a" }), details)).toBe(false);
  });

  it("any long text is shortened until the link fits", () => {
    const huge = "Zeile 😀 & mehr\n".repeat(800);
    for (const d of [draft({ happened: huge, expected: huge, includeSearches: true }), draft({ kind: "idea", idea: huge })]) {
      const url = issueUrl(d, details);
      expect(url.length).toBeLessThanOrEqual(7500);
      expect(linkCut(d, details)).toBe(true);
      const params = new URL(url).searchParams;
      const kept = params.get(d.kind === "idea" ? "idea" : "what") ?? "";
      expect(kept.endsWith("(the rest is on your clipboard)")).toBe(true);
      expect(kept.length).toBeGreaterThan(100);
    }
  });

  it("the GitHub forms are valid YAML: no unquoted value holds a colon and a space", () => {
    // GitHub drops a broken form silently and opens a blank issue instead.
    for (const yml of [bugYml, ideaYml]) {
      for (const line of yml.split(/\r?\n/)) {
        const m = line.match(/^\s*-?\s*[\w-]+:\s+(.*)$/);
        if (!m || /^["'|>\[{]/.test(m[1])) continue;
        expect(m[1], line).not.toMatch(/:\s/);
      }
    }
  });

  it("the GitHub forms have exactly the fields Flick fills", () => {
    const ids = (yml: string) => [...yml.matchAll(/^\s+id:\s*(\S+)/gm)].map((m) => m[1]).sort();
    const bug = issueFields(draft({ includeSearches: true }), details);
    expect(ids(bugYml)).toEqual(Object.keys(bug).sort());
    expect(ids(ideaYml)).toEqual(Object.keys(issueFields(draft({ kind: "idea" }), details)).sort());
  });
});
