import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useRef, useState } from "preact/hooks";
import { onSettingsChanged, onTabRequested, settingsOpenFile, settingsState, type SettingsState } from "./api";
import { Answers } from "./Answers";
import { Appearance } from "./Appearance";
import { General } from "./General";
import { Search } from "./Search";
import { Hotkeys } from "./Hotkeys";
import type { LeaveGuard } from "./listEditorLogic";
import { Shortcuts } from "./Shortcuts";
import { Snippets } from "./Snippets";
import { Report } from "./Report";
import { Updates } from "./Updates";
import { Workspaces } from "./Workspaces";
import { TABS, TAB_LABELS, nextTab, tabFromSearch, type Tab } from "./tabs";

export function App() {
  const [state, setState] = useState<SettingsState | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [tab, setTab] = useState<Tab>(() => tabFromSearch(window.location.search) ?? "general");
  // Each editing tab sets its guard while it is open; it asks Save / Discard / Stay.
  const shortcutsGuard: LeaveGuard = useRef(null);
  const snippetsGuard: LeaveGuard = useRef(null);
  const workspacesGuard: LeaveGuard = useRef(null);
  const hotkeysGuard: LeaveGuard = useRef(null);
  const reportGuard: LeaveGuard = useRef(null);
  const guards: Partial<Record<Tab, LeaveGuard>> = {
    shortcuts: shortcutsGuard,
    snippets: snippetsGuard,
    workspaces: workspacesGuard,
    hotkeys: hotkeysGuard,
    report: reportGuard,
  };
  /** True when the open editor (if any) lets us leave. */
  const mayLeaveTab = async (): Promise<boolean> => {
    const g = guards[tabRef.current]?.current;
    return !g || (await g());
  };
  const tabRef = useRef(tab);
  tabRef.current = tab;
  const goTo = async (next: Tab) => {
    if (next === tabRef.current) return;
    if (!(await mayLeaveTab())) return;
    setTab(next);
  };

  useEffect(() => {
    const load = () => {
      settingsState().then(
        (s) => {
          setLoadError(null);
          setState(s);
        },
        (e) => setLoadError(String(e)),
      );
    };
    // Listen first, so a change between the first load and the listener is not missed.
    const unlisten = onSettingsChanged(load).then(
      (f) => {
        load();
        return f;
      },
      () => {
        load();
        return () => {};
      },
    );
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  // Closing the window leaves the editor too: ask first, as a tab switch does.
  useEffect(() => {
    let off = () => {};
    let gone = false;
    getCurrentWindow()
      .onCloseRequested(async (e) => {
        if (!(await mayLeaveTab())) e.preventDefault();
      })
      .then((f) => (gone ? f() : (off = f)))
      .catch(() => {});
    return () => {
      gone = true;
      off();
    };
  }, []);

  // Rust asks for a tab (the bar's `report`, the tray) while the window is open:
  // through goTo, so an editor with unsaved changes still asks first.
  useEffect(() => {
    const off = onTabRequested((t) => {
      const next = tabFromSearch(`?tab=${encodeURIComponent(t)}`);
      if (next) void goTo(next);
    });
    return () => {
      off.then((f) => f()).catch(() => {});
    };
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey && e.key === "Tab") {
        e.preventDefault();
        void goTo(nextTab(tabRef.current, e.shiftKey ? -1 : 1));
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const broken = state === null || state.file_error != null;

  return (
    <div class="settings">
      <div class="tabs" role="tablist">
        {TABS.map((t) => (
          <button
            key={t}
            role="tab"
            class={t === tab ? "tab active" : "tab"}
            aria-selected={t === tab}
            onClick={() => void goTo(t)}
          >
            {TAB_LABELS[t]}
          </button>
        ))}
      </div>
      {loadError !== null && (
        <div class="banner" role="alert">
          <span>Could not read the settings: {loadError}</span>
        </div>
      )}
      {state?.file_error != null && (
        <div class="banner" role="alert">
          <span>config.toml has a problem: {state?.file_error}</span>
          <button onClick={() => settingsOpenFile().catch(() => {})}>Open the file</button>
        </div>
      )}
      {/* While the file is broken every input inside is disabled, except on
          Report: a broken config is something worth reporting. */}
      <fieldset class="page" disabled={broken && tab !== "report"}>
        <h1>{TAB_LABELS[tab]}</h1>
        {state !== null && tab === "general" && <General state={state} />}
        {state !== null && tab === "appearance" && <Appearance state={state} />}
        {state !== null && tab === "search" && <Search state={state} />}
        {state !== null && tab === "answers" && <Answers state={state} />}
        {state !== null && tab === "shortcuts" && <Shortcuts state={state} guard={shortcutsGuard} />}
        {state !== null && tab === "snippets" && <Snippets state={state} guard={snippetsGuard} />}
        {state !== null && tab === "workspaces" && <Workspaces state={state} guard={workspacesGuard} />}
        {state !== null && tab === "hotkeys" && <Hotkeys state={state} guard={hotkeysGuard} />}
        {tab === "updates" && <Updates />}
        {tab === "report" && <Report guard={reportGuard} />}
      </fieldset>
    </div>
  );
}
