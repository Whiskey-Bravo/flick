/// <reference types="vite/client" />
import "./styles.css";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { DARK, DEFAULT_APPEARANCE, GLASS_DARK_INK, applyAppearance, layoutHeight, menuViewHeight, svgDataUrl, themedSvg, type Appearance } from "./appearance";
import { bmpPixels, boxWithin, inkIsDark, inkStaysDark, LIVE, type Box } from "./glass";
import { GlassPane } from "./glassPane";
import { HIGHLIGHT, LIST, pressed, settled, stepSpring, stretch, type Spring } from "./spring";
import { builtinName, fallbackName, forgetFailedIcons, pickIconSrc, serverUrl } from "./icons";
import {
  actionFailureText, arrowActsOnList, sideActs, capOf, failureText, initial, movedEnough, reduce, rowsFromWheel, completion, highlighted, visibleItems,
  panelItem, queryArgs, queryReply, retryArgs, shownRows as allRows, wantsTick, type Effect, type Event, type Item, type MenuAction, type Point, type Row, type State,
} from "./bar";

type Event_ = MouseEvent;
type Outcome = Extract<Event, { type: "outcome" }>["outcome"];

const panel = document.getElementById("app") as HTMLElement;
panel.className = "panel";

const row = document.createElement("div");
row.className = "input-row";
const pill = document.createElement("span");
pill.className = "pill";
const input = document.createElement("input");
input.type = "text";
input.spellcheck = false;
input.autocomplete = "off";
input.autofocus = true;
input.setAttribute("aria-label", "Search");
// Tab completion's grey preview, laid over the input in the same type: the
// typed text (invisible, to push the rest to the right place) and the part
// Tab would add.
const inputWrap = document.createElement("div");
inputWrap.className = "input-wrap";
const ghost = document.createElement("div");
ghost.className = "ghost";
ghost.setAttribute("aria-hidden", "true");
const ghostTyped = document.createElement("span");
ghostTyped.className = "ghost-typed";
const ghostRest = document.createElement("span");
ghost.append(ghostTyped, ghostRest);
inputWrap.append(input, ghost);
row.append(pill, inputWrap);

const errorLine = document.createElement("div");
errorLine.className = "error";
const list = document.createElement("ul");
list.className = "results";
const listWrap = document.createElement("div");
listWrap.className = "list-wrap";
const track = document.createElement("div");
track.className = "scroll-track";
const thumb = document.createElement("div");
thumb.className = "scroll-thumb";
track.append(thumb);
// The moving highlight of the medium and high animation levels; under
// Minimal it is hidden and each selected row paints its own background.
const marker = document.createElement("div");
marker.className = "sel-marker";
listWrap.append(marker, list, track);
const menuEl = document.createElement("div");
menuEl.className = "menu";
menuEl.setAttribute("role", "menu");
menuEl.hidden = true;
const qrHolder = document.createElement("div");
qrHolder.className = "qr-svg";
const qrCaption = document.createElement("div");
qrCaption.className = "qr-caption";
const qrPanel = document.createElement("div");
qrPanel.className = "qr-panel";
qrPanel.hidden = true;
qrPanel.append(qrHolder, qrCaption);
// The Glass theme's layers, under everything else in the panel and shown
// only by that theme: what is behind the bar (bent near the rim), and a tint
// with the lit edge that keeps the text readable.
const glassLayers = ["glass-back", "glass-tint"].map((name) => {
  const layer = document.createElement("div");
  layer.className = name;
  layer.setAttribute("aria-hidden", "true");
  return layer;
});
panel.append(...glassLayers, row, errorLine, listWrap, qrPanel, menuEl);

// Bundled SVGs by name (src/icons/<name>.svg), as text: they are repainted in
// the theme's text colour and shown as data URLs, made once per theme.
const svgs = import.meta.glob<string>("./icons/*.svg", { eager: true, query: "?raw", import: "default" });
let iconInk = DARK.text;
// Glass: the pin's star in the accent colour, which suits what is behind it.
let starInk: string | null = null;
const STAR = /#7f77dd/gi;
const svgUrls = new Map<string, string>();
const svgUrl = (name: string): string => {
  let url = svgUrls.get(name);
  if (url === undefined) {
    const raw = svgs[`./icons/${name}.svg`] ?? svgs["./icons/file.svg"];
    const themed = themedSvg(raw, iconInk);
    url = svgDataUrl(name === "star" && starInk ? themed.replace(STAR, starInk) : themed);
    svgUrls.set(name, url);
  }
  return url;
};

// Opt-in timing (the back end's FLICK_TIMING): asked once; off means no calls at all.
let timingOn = false;
invoke<boolean>("timing_enabled").then((on) => (timingOn = on), () => {});
/// Reports `name` with the time since `since` (a `performance.now()` value) once the next frame comes.
const reportAtFrame = (name: "page.shown_to_paint" | "page.query_to_paint" | "page.tick", since: number) => {
  if (!timingOn) return;
  requestAnimationFrame(() => {
    invoke("timing_mark", { name, micros: Math.round((performance.now() - since) * 1000) }).catch(() => {});
  });
};

let state: State = initial;
// Rises with every search and starts from the clock, so a reloaded page never
// restarts below the numbers the back end has already seen.
let querySeq = Date.now();
/// Bumped on every `bar:shown`: an activation answered after the bar was
/// shown again belongs to an old session and is dropped.
let shows = 0;

// A fixed 24x24 box, so a late image never moves the row. Server icons fade in
// once loaded; a 404 swaps in the bundled SVG for the kind of thing.
const loadedIcons = new Set<string>();
const failedIcons = new Set<string>();

function renderIcon(item: Item): HTMLSpanElement {
  const box = document.createElement("span");
  box.className = "icon";
  // The page's own rows (Reading…, N more…) have no picture: an empty box keeps the layout.
  if (item.provider === "fold") return box;
  const img = document.createElement("img");
  img.alt = "";
  img.draggable = false;
  const name = builtinName(item.icon);
  const url = serverUrl(item.icon, window.devicePixelRatio || 1);
  if (name !== null) {
    img.src = svgUrl(name);
    img.className = "loaded";
  } else {
    const fallback = svgUrl(fallbackName(item));
    const pick = pickIconSrc(url, loadedIcons, failedIcons, fallback);
    if (pick.src === url) {
      img.onload = () => {
        loadedIcons.add(url);
        img.classList.add("loaded");
      };
      img.onerror = () => {
        img.onerror = null;
        img.onload = () => img.classList.add("loaded");
        failedIcons.add(url);
        img.src = fallback;
      };
    } else {
      img.onload = () => img.classList.add("loaded");
    }
    img.src = pick.src;
    if (pick.visible) img.classList.add("loaded");
  }
  box.append(img);
  if (item.running) {
    const dot = document.createElement("span");
    dot.className = "running";
    dot.title = "Running";
    box.append(dot);
  }
  return box;
}

// ---- Wobble: the highlight and the list's height as weights on springs ----
// Under the Wobble level these two are simulated (spring.ts) instead of
// eased: each move starts from the current speed, so quick moves carry their
// momentum, and the highlight stretches with its speed. Every other level
// leaves both to CSS.
const wobbling = (): boolean =>
  document.documentElement.dataset.motion === "wobble" && !matchMedia("(prefers-reduced-motion: reduce)").matches;
const ROW = 44;

// ---- Glass: the pane follows the panel and the selected row ----
// The pane is made when the Glass theme first comes on, and drawn again
// whenever the panel or the row's piece of glass has moved. Without a
// graphics card to draw on, the picture is shown soft but not bent.
let pane: GlassPane | null = null;
const plainPicture = document.createElement("i");
let glassRadii = { panel: 0, row: 0 };
let glassDrawn = "";
let glassFrame = 0;
// Frames in a row without a move, after which the watching stops.
let glassStill = 0;
const glassOn = (): boolean => document.documentElement.dataset.glass === "true";
const boxOf = (el: Element): Box => {
  const r = el.getBoundingClientRect();
  return { x: r.left, y: r.top, w: r.width, h: r.height };
};
// True when something had moved since the last drawing.
function drawGlass(): boolean {
  if (!pane || !glassOn()) return false;
  const w = panel.clientWidth;
  const h = panel.clientHeight;
  // The moving highlight, or the selected row itself when animations are off.
  const piece = marker.offsetWidth > 0 ? marker : list.querySelector(".result.selected");
  const at = piece ? boxWithin(boxOf(panel), w, boxOf(piece)) : { x: 0, y: 0, w: 0, h: 0 };
  const key = [window.devicePixelRatio, w, h, at.x.toFixed(2), at.y.toFixed(2), at.w.toFixed(2), at.h.toFixed(2)].join();
  if (key === glassDrawn) return false;
  glassDrawn = key;
  pane.draw({ darkInk, panel: { w, h, radius: glassRadii.panel }, row: { ...at, radius: glassRadii.row } });
  return true;
}
// Draws now and keeps up with whatever is animating (springs or CSS alike)
// until nothing has moved for a while.
function followGlass() {
  if (!pane || !glassOn()) return;
  glassStill = 0;
  drawGlass();
  if (!glassFrame) glassFrame = requestAnimationFrame(glassStep);
}
function glassStep() {
  glassStill = drawGlass() ? 0 : glassStill + 1;
  glassFrame = glassStill < 12 ? requestAnimationFrame(glassStep) : 0;
}
new ResizeObserver(followGlass).observe(panel);
// Another scale (a setting, another monitor) needs a sharper or smaller drawing.
window.addEventListener("resize", followGlass);
// The shader lights the rims itself; styles.css does it only where the pane is empty.
function markGlass() {
  document.documentElement.dataset.lens = String(pane?.drawing ?? false);
}
function themeGlass() {
  if (!glassOn()) return;
  if (!pane) {
    pane = new GlassPane(() => {
      markGlass();
      glassDrawn = "";
      followGlass();
      // A live frame that came while there was nothing to draw it with.
      takeFrame();
    });
    glassLayers[0].append(pane.canvas, plainPicture);
  }
  const root = getComputedStyle(document.documentElement);
  glassRadii = {
    panel: parseFloat(getComputedStyle(panel).borderTopLeftRadius) || 0,
    row: parseFloat(root.getPropertyValue("--row-radius")) || 0,
  };
  glassDrawn = "";
  followGlass();
}
// The list's border and padding around its rows.
const LIST_EDGES = 9;
let highlight: Spring = { x: 5, v: 0 };
let highlightTo = 5;
let listTall: Spring = { x: 0, v: 0 };
let listTallTo = 0;
// The position of the last row, where the highlight is squashed instead of passing.
let lastRowAt = 5;
let frame = 0;
let lastFrame = 0;
// The next move is a jump, not a glide: the bar has just opened, or the list has just appeared.
let jumpNext = true;

function paintSprings() {
  // Past the first or last row the highlight is pressed against that edge
  // and squashed; in between it stretches with its speed.
  const p = pressed(highlight.x, 5, lastRowAt, ROW);
  marker.style.translate = `0 ${p.at.toFixed(2)}px`;
  if (p.edge !== 0) {
    marker.style.transformOrigin = p.edge < 0 ? "50% 0" : "50% 100%";
    marker.style.scale = `${(1 + (1 - p.tall) * 0.12).toFixed(4)} ${p.tall.toFixed(4)}`;
  } else {
    const s = stretch(highlight.v);
    marker.style.transformOrigin = "";
    marker.style.scale = s === 0 ? "" : `${(1 - s * 0.25).toFixed(4)} ${(1 + s).toFixed(4)}`;
  }
  list.style.height = `${Math.max(0, listTall.x).toFixed(2)}px`;
  // In this same frame, so the glass never trails the row.
  followGlass();
}

function onFrame(now: number) {
  const seconds = (now - lastFrame) / 1000;
  lastFrame = now;
  highlight = stepSpring(highlight, highlightTo, seconds, HIGHLIGHT);
  listTall = stepSpring(listTall, listTallTo, seconds, LIST);
  if (settled(highlight, highlightTo) && settled(listTall, listTallTo)) {
    highlight = { x: highlightTo, v: 0 };
    listTall = { x: listTallTo, v: 0 };
    frame = 0;
  } else {
    frame = requestAnimationFrame(onFrame);
  }
  paintSprings();
}

// Sends the highlight to `y` and the list to the height of `rows` rows.
function moveTo(y: number, rows: number) {
  if (!wobbling()) {
    if (frame) cancelAnimationFrame(frame);
    frame = 0;
    marker.style.translate = `0 ${y}px`;
    marker.style.scale = "";
    marker.style.transformOrigin = "";
    list.style.height = "";
    highlight = { x: y, v: 0 };
    listTall = { x: rows * ROW + LIST_EDGES, v: 0 };
    return;
  }
  const tall = rows === 0 ? 0 : rows * ROW + LIST_EDGES;
  lastRowAt = 5 + Math.max(0, rows - 1) * ROW;
  // A list that was empty has no place for the highlight to come from.
  if (jumpNext || listTallTo === 0) highlight = { x: y, v: 0 };
  if (jumpNext) listTall = { x: tall, v: 0 };
  jumpNext = false;
  highlightTo = y;
  listTallTo = tall;
  if (!frame && !(settled(highlight, y) && settled(listTall, tall))) {
    lastFrame = performance.now();
    frame = requestAnimationFrame(onFrame);
  }
  paintSprings();
}

// Played once: a row that is moved later must not fade in again.
list.addEventListener("animationend", (e) => (e.target as Element).classList.remove("fresh"));

// Rows on screen at the last render, so only rows that are new fade in.
let paintedKeys = new Set<string>();
// The rows' elements by key, each with what it was drawn from: a row that
// looks the same keeps its element, and with it its icon and its animation.
let drawn = new Map<string, { li: HTMLLIElement; from: string }>();

function renderRows(rows: Row[]) {
  const next: typeof drawn = new Map();
  rows.forEach((item, i) => {
    const index = state.top + i;
    const armed = state.armed === item.id ? state.armedAction ?? "enter" : "";
    const renaming = state.rename?.item.provider === item.provider && state.rename.item.id === item.id;
    const from = JSON.stringify([item, armed, renaming]);
    const old = drawn.get(item.key);
    let li: HTMLLIElement;
    if (old?.from === from) {
      li = old.li;
      li.dataset.index = String(index);
      li.classList.toggle("selected", index === state.selected && highlighted(state));
    } else {
      li = renderItem(item, index, !paintedKeys.has(item.key));
    }
    next.set(item.key, { li, from });
    // Only what is out of place moves: putting an element back in restarts its animation.
    const there = list.children[i];
    if (there !== li) {
      if (there && old?.li === there) there.replaceWith(li);
      else list.insertBefore(li, there ?? null);
    }
  });
  while (list.children.length > rows.length) list.lastElementChild?.remove();
  drawn = next;
}

// A small chevron, drawn like the other inline icons: pointing right, turned down when open.
const CHEVRON = '<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3.5 10.5 8 6 12.5"/></svg>';

function renderItem(item: Row, index: number, fresh: boolean): HTMLLIElement {
  const li = document.createElement("li");
  li.className = "result";
  li.dataset.index = String(index);
  li.dataset.key = item.key;
  if (item.depth > 0) li.style.setProperty("--depth", String(Math.min(item.depth, 5)));
  if (item.provider === "fold") li.classList.add("made");
  if (fresh) {
    li.classList.add("fresh");
    li.style.setProperty("--at", String(index - state.top));
  }
  if (index === state.selected && highlighted(state)) li.classList.add("selected");
  const armed = state.armed === item.id;
  if (armed) li.classList.add("armed");
  const title = document.createElement("span");
  title.className = "title";
  title.textContent = item.title;
  const sub = document.createElement("span");
  sub.className = "subtitle";
  const renaming = state.rename !== null && state.rename.item.provider === item.provider && state.rename.item.id === item.id;
  sub.textContent = renaming
    ? "Enter renames, Esc cancels"
    : !armed
    ? item.subtitle
    : state.armedAction === "uninstall"
      ? `Uninstall ${item.title}? Enter again`
      : state.armedAction === "delete"
        ? "Enter again to move to the Recycle Bin"
        : "Press Enter again to confirm";
  li.append(renderIcon(item), title, sub);
  if (item.pinned) {
    const star = document.createElement("img");
    star.className = "star";
    star.alt = "Pinned";
    star.src = svgUrl("star");
    li.append(star);
  }
  if (item.fold !== "none") {
    const chevron = document.createElement("span");
    chevron.className = item.fold === "unfolded" ? "chevron open" : "chevron";
    chevron.innerHTML = CHEVRON;
    li.append(chevron);
  }
  return li;
}

const MENU_LABELS: Record<MenuAction, string> = {
  pin: "Pin",
  unpin: "Unpin",
  reveal: "Open file location",
  open_folder: "Open in Explorer",
  copy_path: "Copy path",
  admin: "Run as administrator",
  uninstall: "Uninstall",
  close: "Close",
  close_window: "Close window",
  copy: "Copy",
  save_picture: "Save as picture",
  open_terminal: "Open in Terminal",
  open_in_claude: "Open in Claude",
  compress: "Compress to zip",
  properties: "Properties",
  open_with: "Open with…",
  copy_file: "Copy",
  rename: "Rename",
  delete: "Delete",
  keep_offline: "Keep on this device",
  free_up_space: "Free up space",
  more_options: "More options…",
};
/// Where the right-click happened, in window coordinates.
let menuAt: Point = { x: 0, y: 0 };

function renderMenu() {
  const m = state.menu;
  menuEl.hidden = !m;
  if (!m) {
    menuEl.replaceChildren();
    panel.style.minHeight = "";
    return;
  }
  menuEl.replaceChildren(
    ...m.actions.map((action, i) => {
      const entry = document.createElement("div");
      entry.className = "menu-item";
      entry.setAttribute("role", "menuitem");
      if (i === m.selected) entry.classList.add("selected");
      entry.dataset.action = action;
      entry.textContent = MENU_LABELS[action];
      return entry;
    }),
  );
  let at = menuAt;
  if (m.at === "row") {
    // Under the selected row, past its icon.
    const li = list.querySelector<HTMLElement>("li.result.selected");
    const icon = li?.querySelector<HTMLElement>(".icon");
    if (panelItem(state)) {
      // The QR panel stands in for its row (which is rendered but hidden, so
      // it has no box): the menu opens in the panel's top-left corner, clear
      // of the input.
      const box = qrPanel.getBoundingClientRect();
      at = { x: box.left + 12, y: box.top + 12 };
    } else if (li) {
      const box = li.getBoundingClientRect();
      at = { x: icon ? icon.getBoundingClientRect().right : box.left, y: box.bottom };
    }
  }
  // Flip up / shift left when the menu would run past the window edge.
  const w = menuEl.offsetWidth;
  const h = menuEl.offsetHeight;
  const left = at.x + w > window.innerWidth ? at.x - w : at.x;
  const room = menuViewHeight(appearance.acrylic, window.innerHeight);
  const top = Math.max(0, at.y + h > room ? at.y - h : at.y);
  menuEl.style.left = `${Math.max(0, left)}px`;
  menuEl.style.top = `${top}px`;
  // Acrylic: the panel stretches to hold the menu, and the window with it.
  panel.style.minHeight = appearance.acrylic ? `${Math.min(room, top + h + 8)}px` : "";
}

// Only an <svg> built by Flick's backend is injected: anything else is dropped.
let qrMarkup = "";
function renderQr(item: Item) {
  if (item.panel !== qrMarkup) {
    qrMarkup = item.panel;
    const doc = new DOMParser().parseFromString(item.panel, "image/svg+xml");
    const svg = doc.documentElement;
    const safe =
      svg.nodeName === "svg" &&
      !doc.querySelector("parsererror") &&
      !svg.querySelector("script, foreignObject, image, a, style, use, iframe") &&
      ![svg, ...svg.querySelectorAll("*")].some((el) => [...el.attributes].some((a) => /^on/i.test(a.name) || /^(javascript|data):/i.test(a.value.trim())));
    if (safe) qrHolder.replaceChildren(document.importNode(svg, true));
    else qrHolder.replaceChildren();
  }
  qrCaption.textContent = item.title;
}

// Live rows (the clock) ask again at the start of each wall-clock second. One
// timer at most; it clears itself once no live row shows.
let tickTimer: number | null = null;

function scheduleTick() {
  if (!wantsTick(state)) {
    if (tickTimer !== null) clearTimeout(tickTimer);
    tickTimer = null;
    return;
  }
  if (tickTimer !== null) return;
  tickTimer = window.setTimeout(() => {
    tickTimer = null;
    dispatch({ type: "tick" });
  }, 1000 - (Date.now() % 1000) + 5);
}

function render() {
  if (input.value !== state.text) {
    input.value = state.text;
    input.setSelectionRange(state.text.length, state.text.length);
  }
  pill.hidden = !state.scope && !state.rename;
  pill.textContent = state.rename ? "Rename" : state.scope?.prompt ?? "";
  input.placeholder = state.scope ? "" : "Search apps and settings";
  errorLine.hidden = !state.error;
  errorLine.textContent = state.error ?? "";
  const rows = visibleItems(state);
  const qr = panelItem(state);
  qrPanel.hidden = !qr;
  if (qr) renderQr(qr);
  listWrap.hidden = rows.length === 0 || !!qr;
  renderRows(rows);
  paintedKeys = new Set(rows.map((r) => r.key));
  list.style.setProperty("--rows", String(rows.length));
  // 5px: the list's top border and padding. Out of view: parked on the nearest edge.
  const at = Math.max(0, Math.min(state.selected - state.top, Math.max(0, rows.length - 1)));
  // Coming out of hiding (tab completion: the first arrow), the highlight
  // appears on its row instead of gliding there from where it last was.
  const markerHidden = rows.length === 0 || !highlighted(state);
  if (marker.hidden && !markerHidden) jumpNext = true;
  marker.hidden = markerHidden;
  moveTo(5 + at * 44, rows.length);
  followGlass();
  // The grey preview, unless the text is too long to line it up with.
  const whole = completion(state);
  const fits = input.scrollWidth <= input.clientWidth;
  ghost.hidden = whole === null || !fits;
  ghostTyped.textContent = whole === null ? "" : state.text;
  ghostRest.textContent = whole === null ? "" : whole.slice(state.text.length);
  const cap = capOf(state);
  const len = allRows(state).length;
  track.hidden = len <= cap;
  if (len > cap) {
    thumb.style.height = `${(cap / len) * 100}%`;
    thumb.style.top = `${(state.top / len) * 100}%`;
  }
  renderMenu();
  scheduleTick();
  // Invisible while hidden (medium and high levels), so the next open starts
  // from nothing; anything that brings the bar back clears it.
  panel.classList.toggle("closed", state.hidden);
  // Acrylic: the window follows the panel. Also from here, not only from the
  // resize observer: after a show the height is told again even if unchanged.
  reportShape();
}

/// A live row's new text, written into its element: the rows, the marker, the
/// icons and the animations stay as they are. False when the row's element is
/// not on screen (the caller then renders normally).
function patchLiveRow(item: Item): boolean {
  // Live rows are search results (depth 0).
  const shown = state.items.find((i) => i.provider === item.provider && i.id === item.id);
  const key = allRows(state).find((r) => r.depth === 0 && r.provider === item.provider && r.id === item.id)?.key;
  const li = Array.from(list.children).find((c): c is HTMLElement => c instanceof HTMLElement && c.dataset.key === key);
  const title = li?.querySelector(".title");
  const sub = li?.querySelector(".subtitle");
  if (!shown || !title || !sub) return false;
  const kept = drawn.get(key ?? "");
  if (kept) kept.from = ""; // no longer what it was drawn from
  title.textContent = shown.title;
  if (state.armed !== shown.id) sub.textContent = shown.subtitle;
  return true;
}

function dispatch(event: Event) {
  const { state: next, effects } = reduce(state, event);
  const before = state;
  state = next;
  if (next !== before) {
    if (event.type === "liveRowResult" && patchLiveRow(event.item)) scheduleTick();
    else render();
  } else scheduleTick();
  effects.forEach(run);
}

/// Where Windows' menu for row `index` opens: the row's left edge and bottom,
/// in physical pixels from the window's top-left corner. The back end adds
/// the window's screen position: the page's own `screenX` is not in screen
/// pixels on a monitor whose scaling differs from the main one's.
function moreOptionsAt(index: number): { x: number; y: number } {
  const li = list.querySelector<HTMLElement>(`li.result[data-index="${index}"]`);
  const box = li?.getBoundingClientRect() ?? input.getBoundingClientRect();
  const scale = window.devicePixelRatio || 1;
  return { x: Math.round(box.left * scale), y: Math.round(box.bottom * scale) };
}

/// Rows with a `liveRow` request on its way: a slow reply is never overtaken by another ask.
const liveInFlight = new Set<string>();

function run(effect: Effect) {
  switch (effect.type) {
    case "query": {
      const seq = ++querySeq;
      const sent = performance.now();
      // `again`: an unnumbered retry is allowed (once; it is never cancelled).
      const ask = (args: ReturnType<typeof queryArgs>, again: boolean): void => {
        invoke<Item[] | null>("query", args)
          .then((items) => {
            if (seq !== querySeq) return;
            const reply = queryReply(items);
            if (reply === "ask again") {
              if (again) ask(retryArgs(effect), false);
              else dispatch({ type: "queryFailed", message: "no answer" });
              return;
            }
            dispatch(reply);
            reportAtFrame("page.query_to_paint", sent);
          })
          .catch((err) => {
            if (seq === querySeq) dispatch({ type: "queryFailed", message: String(err) });
          });
      };
      ask(queryArgs(effect, seq), true);
      break;
    }
    case "liveRow": {
      const key = `${effect.provider}\u0000${effect.id}`;
      if (liveInFlight.has(key)) break;
      liveInFlight.add(key);
      const at = shows;
      const sent = performance.now();
      invoke<Item | null>("live_row", { provider: effect.provider, id: effect.id })
        .then((item) => {
          liveInFlight.delete(key);
          if (at !== shows || !item) return;
          dispatch({ type: "liveRowResult", item });
          reportAtFrame("page.tick", sent);
        })
        .catch(() => liveInFlight.delete(key));
      break;
    }
    case "activate": {
      const at = shows;
      invoke<Outcome>("activate", {
        provider: effect.item.provider,
        id: effect.item.id,
        modifier: effect.modifier,
        text: effect.text,
        scope: effect.scope,
      })
        .then((outcome) => {
          if (at === shows) dispatch({ type: "outcome", outcome });
        })
        .catch((err) => {
          if (at === shows) dispatch({ type: "failed", message: failureText(effect.item, err) });
        });
      break;
    }
    case "unfold": {
      const at = shows;
      const { key, path } = effect;
      type Reply = Extract<Event, { type: "unfolded" }>["reply"];
      const denied: Reply = { state: "denied", rows: [], more: 0, typed: "" };
      invoke<Reply>("unfold", { path })
        .then((reply) => {
          if (at === shows) dispatch({ type: "unfolded", key, path, reply });
        })
        .catch(() => {
          if (at === shows) dispatch({ type: "unfolded", key, path, reply: denied });
        });
      break;
    }
    case "loadPast":
      invoke<string[]>("past_searches")
        .then((items) => dispatch({ type: "past", items }))
        .catch(() => {});
      break;
    case "togglePin": {
      const at = shows;
      invoke<boolean>("toggle_pin", { provider: effect.item.provider, id: effect.item.id })
        .then((pinned) => {
          if (at === shows) dispatch({ type: "pinned", provider: effect.item.provider, id: effect.item.id, pinned });
        })
        .catch((err) => {
          if (at === shows) dispatch({ type: "failed", message: failureText(effect.item, err) });
        });
      break;
    }
    case "act": {
      const at = shows;
      invoke<Outcome>("act", { provider: effect.item.provider, id: effect.item.id, action: effect.action })
        .then((outcome) => {
          if (at !== shows) return;
          // A delete that went through: the list asks again, the row is gone.
          // A delete declined in Windows' prompt is "keep": nothing changed.
          if (outcome.kind === "removed") dispatch({ type: "deleted", item: effect.item });
          else dispatch({ type: "outcome", outcome });
        })
        .catch((err) => {
          if (at === shows) dispatch({ type: "failed", message: actionFailureText(effect.item, effect.action, err) });
        });
      break;
    }
    case "rename": {
      const at = shows;
      invoke<string | null>("rename", { provider: effect.item.provider, id: effect.item.id, newName: effect.name })
        .then((id) => {
          // null: the user said No to a prompt of Windows' own.
          if (at === shows) dispatch(id === null ? { type: "renameDeclined" } : { type: "renamed", id });
        })
        .catch((err) => {
          if (at === shows) dispatch({ type: "failed", message: actionFailureText(effect.item, "rename", err) });
        });
      break;
    }
    case "moreOptions": {
      const at = shows;
      const { x, y } = moreOptionsAt(effect.index);
      invoke<boolean>("more_options", { provider: effect.item.provider, id: effect.item.id, x, y })
        .then((ran) => {
          if (at !== shows) return;
          // A command ran: the back end hides the bar. Dismissed: the bar stays and types again.
          dispatch({ type: "outcome", outcome: { kind: ran ? "hide" : "keep" } });
          if (!ran) input.focus();
        })
        .catch((err) => {
          if (at !== shows) return;
          dispatch({ type: "failed", message: actionFailureText(effect.item, "more_options", err) });
          // The bar stays, as when the menu is dismissed: it types again.
          input.focus();
        });
      break;
    }
    case "selectName":
      input.setSelectionRange(effect.start, effect.end);
      break;
    case "hide":
      invoke("hide").catch(() => {});
      break;
    default: {
      const unhandled: never = effect;
      void unhandled;
    }
  }
}

// Text typed through an IME or a dead key is ordinary search text: rewriting
// the field mid-composition would garble it, so it never switches to a path.
input.addEventListener("input", (e) => dispatch({ type: "input", text: input.value, composing: (e as InputEvent).isComposing }));

const KEYS = ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Enter", "Escape", "F1", "p", "Tab"] as const;
// Browser defaults that make no sense in a launcher: focus change, help, reload, print, find.
const SWALLOWED = ["Tab", "F1", "F5"];
const SWALLOWED_CTRL = ["p", "f", "r"];
document.addEventListener("keydown", (e) => {
  if (SWALLOWED.includes(e.key) || (e.ctrlKey && SWALLOWED_CTRL.includes(e.key.toLowerCase()))) e.preventDefault();
  if (e.ctrlKey && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "s" && !e.repeat) {
    e.preventDefault();
    dispatch({ type: "savePanel" });
  }
});
const rowIndex = (e: Event_): number | null => {
  const li = (e.target as Element | null)?.closest<HTMLElement>("li.result");
  return li?.dataset.index === undefined ? null : Number(li.dataset.index);
};
document.addEventListener("contextmenu", (e) => {
  e.preventDefault();
  if ((e.target as Element | null)?.closest(".qr-panel") && panelItem(state)) {
    menuAt = { x: e.clientX, y: e.clientY };
    dispatch({ type: "menu", index: 0 });
    return;
  }
  const index = rowIndex(e);
  if (index === null) {
    if (state.menu) dispatch({ type: "menuClose" });
    return;
  }
  menuAt = { x: e.clientX, y: e.clientY };
  dispatch({ type: "menu", index });
});
window.addEventListener("blur", () => dispatch({ type: "blurred" }));
// The window got the keyboard (back): typing goes to the input again.
window.addEventListener("focus", () => input.focus());

input.addEventListener("keydown", (e) => {
  const key = KEYS.find((k) => k === (e.key.length === 1 ? e.key.toLowerCase() : e.key));
  if (!key || e.isComposing) return;
  if (key === "p" && !e.ctrlKey) return; // plain p is text
  // Left and Right move the caret unless it sits at the end of the text.
  if (
    (key === "ArrowLeft" || key === "ArrowRight") &&
    !(
      arrowActsOnList(key, input.selectionStart, input.selectionEnd, input.value.length, e.ctrlKey || e.shiftKey || e.altKey || e.metaKey) &&
      sideActs(state, key === "ArrowRight")
    )
  )
    return;
  e.preventDefault();
  // Held Enter/Escape must not repeat: it would skip the two-step confirm.
  if (e.repeat && (key === "Enter" || key === "Escape" || key === "F1" || key === "p" || key === "Tab")) return;
  dispatch({ type: "key", key, ctrl: e.ctrlKey, shift: e.shiftKey });
});

// The wheel scrolls the list by whole rows; leftover pixels carry to the next tick.
let wheelAcc = 0;
listWrap.addEventListener(
  "wheel",
  (e) => {
    e.preventDefault();
    const r = rowsFromWheel(wheelAcc, e.deltaY);
    wheelAcc = r.acc;
    if (r.rows !== 0) dispatch({ type: "wheel", rows: r.rows });
  },
  { passive: false },
);

// Hover selects only when the pointer really moved: rows replaced under a still
// pointer fire mouse events too, and must not steal the keyboard selection.
let lastPointer: Point | null = null;
list.addEventListener("mousemove", (e) => {
  const at = { x: e.clientX, y: e.clientY };
  if (!movedEnough(lastPointer, at)) return;
  lastPointer = at;
  const index = rowIndex(e);
  // Dispatching re-renders the rows, which would swallow a click in progress.
  if (index !== null && index !== state.selected && !state.menu) dispatch({ type: "hover", index });
});
document.addEventListener("click", (e) => {
  if (e.button !== 0) return;
  const target = e.target as Element | null;
  // The window is taller than the bar, to leave room for the rows; a click
  // on that empty part is a click beside the bar, and closes it like one.
  if (!target || !panel.contains(target)) {
    if (state.menu) dispatch({ type: "menuClose" });
    else invoke("hide").catch(() => {});
    return;
  }
  const entry = target?.closest<HTMLElement>(".menu-item");
  if (entry) {
    dispatch({ type: "menuPick", action: entry.dataset.action as MenuAction });
    return;
  }
  if (target?.closest(".qr-panel") && panelItem(state)) {
    dispatch({ type: "click", index: 0, ctrl: e.ctrlKey, shift: e.shiftKey });
    return;
  }
  const index = rowIndex(e);
  if (index !== null && target.closest(".chevron")) {
    dispatch(state.menu ? { type: "menuClose" } : { type: "fold", index });
    return;
  }
  if (index !== null) dispatch({ type: "click", index, ctrl: e.ctrlKey, shift: e.shiftKey });
  else if (state.menu) dispatch({ type: "menuClose" });
});

document.addEventListener("mousedown", (e) => {
  // Keep focus in the input. A press in the input itself keeps its default,
  // so the mouse can place the caret and select text there.
  if (e.target === input) return;
  e.preventDefault();
  input.focus();
});

const listenFailed = (err: unknown) => dispatch({ type: "failed", message: `Event listener failed: ${err}` });

const afterShow = (event: Event) => {
  const handled = performance.now();
  forgetFailedIcons(failedIcons); // a failed icon is asked for again
  drawn.clear();
  shows++; // drop activation results from before this show
  querySeq++; // drop answers to queries from before this show
  jumpNext = true; // nothing glides in from where it was when the bar closed
  shapeSent = -1; // Acrylic: the back end shrank the window for the show
  dispatch(event);
  // Acrylic: at once, not at the next frame: the window is 1 px tall until then.
  sendShape();
  reportAtFrame("page.shown_to_paint", handled);
  input.focus();
  // The opening animation of the medium and high levels, played from its
  // start on every show (a no-op under Minimal).
  panel.classList.remove("opening");
  void panel.offsetWidth;
  panel.classList.add("opening");
};
const shownListener = listen("bar:shown", () => afterShow({ type: "shown" }));
// A direct hotkey's item needs a second Enter: the bar opens with it armed.
listen<Item>("bar:armed", (e) => afterShow({ type: "armed", item: e.payload })).catch(listenFailed);
// A workspace run had failures: the bar opens with the text and the error.
listen<{ text: string; error: string }>("bar:reopen", (e) => afterShow({ type: "reopen", text: e.payload.text, error: e.payload.error })).catch(listenFailed);
// A direct hotkey's item asks to choose: the bar opens in its pick list.
listen<{ prompt: string; scope: string }>("bar:step", (e) => afterShow({ type: "scoped", prompt: e.payload.prompt, scope: e.payload.scope })).catch(listenFailed);
shownListener.catch(listenFailed);
// A rate or forecast arrived: the bar asks again if the text is still the same.
listen("answers:ready", () => dispatch({ type: "answersReady" })).catch(listenFailed);
listen("update:changed", () => dispatch({ type: "updateChanged" })).catch(listenFailed);
// The back end hid the bar (Esc, focus loss, an activation): no live updates until it is shown again.
listen("bar:hidden", () => dispatch({ type: "hidden" })).catch(listenFailed);
listen<string | null>("config:error", (e) => dispatch({ type: "configError", message: e.payload })).catch(listenFailed);

// The theme and animation level: asked once, then pushed on every change.
let appearance: Appearance = DEFAULT_APPEARANCE;
// Acrylic: the back end keeps the bar window as tall as the panel, so Windows' blur
// shows only behind it. Told the panel's height whenever it changes.
// At most once per frame: a list growing row by row resizes the window once.
let shapeSent = -1;
let shapeFrame = 0;
const sendShape = () => {
  shapeFrame = 0;
  if (!appearance.acrylic) {
    shapeSent = -1;
    return;
  }
  // The laid-out height: the opening animation's scaling would read short.
  const height = layoutHeight(getComputedStyle(panel));
  if (height === shapeSent) return;
  shapeSent = height;
  invoke("bar_shape", { height }).catch(() => {});
};
const reportShape = () => {
  if (!shapeFrame) shapeFrame = requestAnimationFrame(sendShape);
};
new ResizeObserver(reportShape).observe(panel);
// Glass over a light picture writes in dark ink.
let darkInk = false;
const paint = () => {
  const colors = appearance.glass && darkInk ? GLASS_DARK_INK : appearance.colors;
  applyAppearance(appearance, colors, document.documentElement);
  document.documentElement.dataset.ink = appearance.glass && darkInk ? "dark" : "light";
  const star = appearance.glass ? colors.accent : null;
  if (colors.text !== iconInk || star !== starInk) {
    iconInk = colors.text;
    starInk = star;
    svgUrls.clear();
    drawn.clear();
  }
  themeGlass();
  render();
};
const themed = (a: Appearance) => {
  appearance = a;
  dispatch({ type: "options", tabCompletion: a.tab_completion });
  paint();
};
listen<Appearance>("appearance:changed", (e) => themed(e.payload)).catch(listenFailed);
invoke<Appearance>("appearance").then(themed, () => {});

// Glass only: the back end takes a picture of what is behind the bar just
// before each show and says so here; the glass pane draws it. It is let go
// when the bar hides.
let backdropId = 0;
// The live picture (live.rs), which takes over from the still one: memory
// shared with the back end, and whether a frame of it has been drawn.
type Live = { memory: ArrayBuffer; head: Uint32Array; width: number; height: number; drawn: boolean };
type SharedBufferEvent = { getBuffer: () => ArrayBuffer; additionalData?: { glass?: { width: number; height: number } } };
type WebView = { addEventListener: (type: "sharedbufferreceived", listener: (e: SharedBufferEvent) => void) => void; releaseBuffer: (b: ArrayBuffer) => void };
const webview = (window as unknown as { chrome?: { webview?: WebView } }).chrome?.webview;
let live: Live | null = null;
let inkChanged = 0;
const setInk = (dark: boolean) => {
  if (dark === darkInk) return;
  darkInk = dark;
  inkChanged = performance.now();
  paint();
};
// A live picture changes the ink at most twice a second; the last one counts.
const INK_REST = 500;
let inkTimer = 0;
const followInk = (brightness: number) => {
  clearTimeout(inkTimer);
  const change = () => setInk(inkStaysDark(brightness, darkInk));
  const rest = inkChanged + INK_REST - performance.now();
  if (rest > 0) inkTimer = window.setTimeout(change, rest);
  else change();
};
// Lets the shared memory go. The pane must not hold on to a frame in it, but
// shows the last one until there is another picture or the bar hides.
const endLive = () => {
  if (!live) return;
  if (live.drawn) pane?.release();
  clearTimeout(inkTimer);
  webview?.releaseBuffer(live.memory);
  live = null;
};
const canTake = (): boolean => live !== null && pane !== null && pane.works && glassOn();
// Draws the newest frame; false when there is none that is new.
const takeFrame = (): boolean => {
  if (!live || !pane || !canTake()) return false;
  const seq = live.head[LIVE.seq];
  if (seq === live.head[LIVE.seen]) return false;
  const { memory, width, height } = live;
  const slot = seq % LIVE.slots;
  const size = width * height * 4;
  const bytes = new Uint8Array(memory, LIVE.header + slot * size, size);
  const brightness = live.head[LIVE.brightness + slot];
  pane.show({ width, height, bytes, format: "bgra", bottomFirst: false });
  if (!live.drawn) {
    live.drawn = true;
    markGlass();
    glassDrawn = "";
    followGlass();
  }
  live.head[LIVE.seen] = seq;
  followInk(brightness);
  return true;
};
// While something moves behind the bar the newest frame is taken right before
// the page draws, which no message from the back end could be in time for.
// After a while without one the page sleeps until it is told of the next.
let liveFrame = 0;
let liveStill = 0;
const liveStep = () => {
  liveFrame = 0;
  if (!live) return;
  liveStill = takeFrame() ? 0 : liveStill + 1;
  if (liveStill < 20) {
    liveFrame = requestAnimationFrame(liveStep);
    return;
  }
  live.head[LIVE.awake] = 0;
  // One that came at the last moment.
  if (canTake() && live.head[LIVE.seq] !== live.head[LIVE.seen]) wakeLive();
};
const wakeLive = () => {
  if (!live) return;
  live.head[LIVE.awake] = 1;
  liveStill = 0;
  takeFrame();
  if (!liveFrame) liveFrame = requestAnimationFrame(liveStep);
};
webview?.addEventListener("sharedbufferreceived", (e) => {
  const glass = e.additionalData?.glass;
  if (!glass) return;
  endLive();
  const memory = e.getBuffer();
  live = { memory, head: new Uint32Array(memory, 0, LIVE.header / 4), ...glass, drawn: false };
  // The first frame may be in it already.
  wakeLive();
});
listen("bar:frame", wakeLive).catch(listenFailed);
const setBackdrop = async (id: number) => {
  endLive();
  backdropId = id;
  const url = `http://flick-backdrop.localhost/${id}`;
  const plain = id > 0 && !pane?.works;
  document.documentElement.style.setProperty("--backdrop", plain ? `url("${url}")` : "none");
  if (id === 0 || !pane?.works) {
    pane?.show(null);
    markGlass();
    return;
  }
  const file = await fetch(url).then((r) => (r.ok ? r.arrayBuffer() : null), () => null);
  // Hidden or shown again meanwhile, or live already: that picture is no longer the one.
  if (backdropId !== id || live?.drawn) return;
  const picture = file && bmpPixels(file);
  pane.show(picture ? { ...picture, format: "bgr", bottomFirst: true } : null);
  markGlass();
  glassDrawn = "";
  followGlass();
};
listen<{ id: number; brightness: number }>("bar:backdrop", (e) => {
  setBackdrop(e.payload.id);
  setInk(e.payload.id > 0 && inkIsDark(e.payload.brightness));
}).catch(listenFailed);
listen("bar:hidden", () => setBackdrop(0)).catch(listenFailed);

render();
input.focus();

// The first show (first start) can fire before the listener above is in place,
// so its `bar:shown` is lost. Ask for the empty-bar rows once the listener is
// registered. A typed query bumps `querySeq` and so wins over a late answer.
void shownListener.then(() => run({ type: "query", text: "", scope: null }), () => {});
