import { invoke } from "@tauri-apps/api/core";
import type { Colors } from "../appearance";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type ShortcutDef = {
  name: string;
  aliases: string[];
  about: string;
  run?: string;
  wsl?: string;
  open?: string;
  terminal?: boolean;
  admin: boolean;
  pick?: string;
  choices: string[];
  /** A file whose icon (or, for a .png, picture) the row shows, or `shell:AppsFolder\<id>`. */
  icon?: string;
};

/** The colours of the custom theme; one left out is taken from the dark theme. */
export type CustomTheme = Partial<Colors>;

/** A theme as Settings shows it: `custom` carries the colours it has now. */
export type ThemeInfo = { name: string; colors: Colors; glass: boolean; acrylic: boolean };

export type ItemRef = { provider: string; id: string; title: string };
export type WorkspaceDef = { name: string; aliases: string[]; items: ItemRef[] };
/** A text pasted by typing its name. */
export type SnippetDef = { name: string; text: string };
export type DirectHotkeyDef = { keys: string; item: ItemRef };

export type PickRow = {
  provider: string;
  id: string;
  title: string;
  subtitle: string;
  icon: string;
  confirm: boolean;
};

export type KeyStatusRow = {
  keys: string;
  state: "ok" | "taken" | "not_found" | "weak" | "clash" | "invalid" | "duplicate";
  message: string;
};

export type Config = {
  hotkey: string;
  wsl_distro: string;
  file_roots: string[];
  /** The two languages of `tr`, yours first; left out while it is German and English. */
  tr_languages?: string[];
  history: boolean;
  online: boolean;
  weather_city: string;
  currency: string;
  temperature_unit: string;
  search_engine: string;
  check_updates: boolean;
  win_key: boolean;
  show_taskbar: boolean;
  tab_completion: boolean;
  /** "" is none (the default yellow). */
  emoji_skin_tone: string;
  /** "" is dark. */
  theme: string;
  /** Left out of the config while it has no colours. */
  custom_theme?: CustomTheme;
  /** "" is minimal. */
  animations: string;
  shortcut: ShortcutDef[];
  workspace: WorkspaceDef[];
  snippet: SnippetDef[];
  direct_hotkey: DirectHotkeyDef[];
};

export type SettingsState = {
  /** The last good config. */
  config: Config;
  /** Error of the file as it is now, if it does not parse or validate. */
  file_error: string | null;
  /** Usable WSL distros; null when WSL is absent or not detected yet. */
  distros: string[] | null;
  start_at_login: boolean;
  version: string;
  /** Every theme with its colours, in display order. */
  themes: ThemeInfo[];
  /** Whether Windows can show the Acrylic theme's live blur right now. */
  acrylic_live: boolean;
  glass_live: boolean;
  /** The languages `tr` knows, as [code, name]. */
  languages: [string, string][];
};

/** One setting; an empty string or list means "unset". */
export type Setting =
  | { key: "hotkey"; value: string }
  | { key: "wsl_distro"; value: string }
  | { key: "file_roots"; value: string[] }
  | { key: "tr_languages"; value: string[] }
  | { key: "history"; value: boolean }
  | { key: "online"; value: boolean }
  | { key: "weather_city"; value: string }
  | { key: "currency"; value: string }
  | { key: "temperature_unit"; value: string }
  | { key: "search_engine"; value: string }
  | { key: "check_updates"; value: boolean }
  | { key: "win_key"; value: boolean }
  | { key: "show_taskbar"; value: boolean }
  | { key: "tab_completion"; value: boolean }
  | { key: "emoji_skin_tone"; value: string }
  | { key: "theme"; value: string }
  | { key: "animations"; value: string }
  | { key: "custom_theme"; value: CustomTheme };

export type ShortcutField = "name" | "aliases" | "target" | "admin" | "pick" | "choices";

export type FieldError = { field: ShortcutField; message: string };

/** Why a shortcut could not be saved: a rule of one field, or the file itself. */
export type SaveError = FieldError | string;

export type PinRow = {
  provider: string;
  id: string;
  title: string;
  subtitle: string;
  icon: string;
  /** False when the provider can no longer rebuild the item; `title` is then the stored id. */
  found: boolean;
};

export const settingsState = () => invoke<SettingsState>("settings_state");
export const settingsSet = (setting: Setting) => invoke<void>("settings_set", { setting });
export const settingsSaveShortcut = (original: string | null, def: ShortcutDef) =>
  invoke<void>("settings_save_shortcut", { original, def });
export const settingsCheckShortcut = (original: string | null, def: ShortcutDef) =>
  invoke<FieldError | null>("settings_check_shortcut", { original, def });
export const settingsDeleteShortcut = (name: string) => invoke<void>("settings_delete_shortcut", { name });
export const settingsSetStartAtLogin = (on: boolean) => invoke<boolean>("settings_set_start_at_login", { on });
export const settingsClearHistory = () => invoke<void>("settings_clear_history");
export const settingsPickFolder = () => invoke<string | null>("settings_pick_folder");
export const settingsPickIcon = () => invoke<string | null>("settings_pick_icon");
export const settingsPins = () => invoke<PinRow[]>("settings_pins");
export const settingsMovePin = (provider: string, id: string, up: boolean) =>
  invoke<void>("settings_move_pin", { provider, id, up });
/** Resolves to the city's label ("Paris, France"); rejects with a short message. */
export const settingsCheckCity = (city: string) => invoke<string>("settings_check_city", { city });
/** The currencies `currency` accepts. */
export const settingsCurrencies = () => invoke<string[]>("settings_currencies");
/** Releases (true) or restores (false) the global hotkey while the hotkey box captures keys. */
export const settingsPauseHotkey = (paused: boolean) => invoke<void>("settings_pause_hotkey", { paused });
/** Pins or unpins an item; resolves to whether it is now pinned. */
export const togglePin = (provider: string, id: string) => invoke<boolean>("toggle_pin", { provider, id });
export const settingsSearchItems = (text: string, forWorkspace: boolean) =>
  invoke<PickRow[]>("settings_search_items", { text, forWorkspace });
/** For each item, whether its provider can still rebuild it. */
export const settingsItemsFound = (items: ItemRef[]) => invoke<boolean[]>("settings_items_found", { items });
export const settingsSaveWorkspace = (original: string | null, def: WorkspaceDef) =>
  invoke<void>("settings_save_workspace", { original, def });
/** The first problem with the workspace, or null. */
export const settingsCheckWorkspace = (original: string | null, def: WorkspaceDef) =>
  invoke<string | null>("settings_check_workspace", { original, def });
export const settingsDeleteWorkspace = (name: string) => invoke<void>("settings_delete_workspace", { name });

export const settingsSaveSnippet = (original: string | null, def: SnippetDef) =>
  invoke<void>("settings_save_snippet", { original, def });
/** The first problem with the snippet, or null. */
export const settingsCheckSnippet = (original: string | null, def: SnippetDef) =>
  invoke<string | null>("settings_check_snippet", { original, def });
export const settingsDeleteSnippet = (name: string) => invoke<void>("settings_delete_snippet", { name });
export const settingsSaveHotkey = (original: string | null, def: DirectHotkeyDef) =>
  invoke<void>("settings_save_hotkey", { original, def });
export const settingsDeleteHotkey = (keys: string) => invoke<void>("settings_delete_hotkey", { keys });
export const settingsHotkeyStatus = () => invoke<KeyStatusRow[]>("settings_hotkey_status");
/** Why the Win key cannot open Flick right now, or null when it can (or the switch is off). */
export const settingsWinKeyStatus = () => invoke<string | null>("settings_win_key_status");
export const settingsOpenFile = () => invoke<void>("settings_open_file");

/** Runs `handler` when a list the picker searches (devices, drives, Wi-Fi) has been read. */
export const onAnswersReady = (handler: () => void): Promise<UnlistenFn> => listen("answers:ready", handler);

/** Runs `handler` after every config reload. */
/** What a report can carry (see `reportText.ts`). */
export const reportDetails = () => invoke<import("./reportText").Details>("report_details");
/** Copies the report and opens the pre-filled GitHub issue. */
export const openReport = (url: string, text: string) => invoke<void>("open_report", { url, text });
/** Rust asks an open window to show a tab (the bar's `report`, the tray). */
export const onTabRequested = (handler: (tab: string) => void): Promise<UnlistenFn> =>
  listen<string>("settings:tab", (e) => handler(e.payload));
export const onSettingsChanged = (handler: () => void): Promise<UnlistenFn> =>
  listen("settings:changed", handler);
