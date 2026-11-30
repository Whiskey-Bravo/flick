export type Tab = "general" | "appearance" | "search" | "answers" | "shortcuts" | "snippets" | "workspaces" | "hotkeys" | "updates" | "report";

/** The tab names as the window shows them; the key order is the tab order. */
export const TAB_LABELS: Record<Tab, string> = {
  general: "General",
  appearance: "Appearance",
  search: "Search",
  answers: "Quick answers",
  shortcuts: "Shortcuts",
  snippets: "Snippets",
  workspaces: "Workspaces",
  hotkeys: "Hotkeys",
  updates: "Updates",
  report: "Report",
};

export const TABS = Object.keys(TAB_LABELS) as Tab[];

/** The tab a `?tab=` in the page's address asks for, if it is one. */
export function tabFromSearch(search: string): Tab | null {
  const t = new URLSearchParams(search).get("tab");
  return t !== null && (TABS as string[]).includes(t) ? (t as Tab) : null;
}

/** The tab `step` places after `tab` (Ctrl+Tab is +1, Ctrl+Shift+Tab is -1), wrapping at the ends. */
export function nextTab(tab: Tab, step: 1 | -1): Tab {
  const i = TABS.indexOf(tab);
  return TABS[(i + step + TABS.length) % TABS.length];
}
