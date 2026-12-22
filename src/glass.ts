// The Glass theme's lens: how the picture behind the panel is bent near the
// panel's rim, the way a pane of thick glass bends what is seen through its
// edge. The maths is here twice: as plain functions (tested), and in the
// shader that draws it on the graphics card (glassPane.ts), which takes its
// constants from here.

// How far in from the rim the bending reaches, and the largest shift (CSS px),
// reached only at the rim itself: the edge is a rounded slab of glass (see
// `refraction`), so inside the band the picture barely moves.
export const LENS_EDGE = 44;
export const LENS_SHIFT = 52;
// The selected row is a small piece of glass of its own, with a thinner edge.
export const ROW_EDGE = 14;
export const ROW_SHIFT = 11;

// Glass bends light by its refractive index; ordinary glass is about 1.5.
export const GLASS_INDEX = 1.5;

// Glass splits light a little: red bends most at the rim and blue least, so
// edges in the picture get a thin colour fringe there. Each channel's share
// of the shift.
export const LENS_SPREAD: [number, number, number] = [1.07, 1, 0.94];
export const ROW_SPREAD: [number, number, number] = [1.1, 1, 0.91];

// How soft the picture is (the blur's standard deviation, CSS px): under the
// text, and at the rim, where the bend is to be seen; from the one to the
// other within CLEAR px of the rim.
export const BLUR = 5.5;
export const RIM_BLUR = 1.3;
export const CLEAR = 18;

// The tint over the picture for the text, and how strong the light on the
// rim is. It comes from the upper left.
export const VEIL = 0.22;
export const LIGHT = 1.1;

// How far light is bent through the rounded edge at `t` (0 where the band
// starts inside, 1 at the rim), as a share of the bend at the rim. The edge's
// profile is a squircle, height (1 - t^4)^(1/4): flat at first, falling
// steeply at the rim. Light coming straight through a surface tilted by
// angle a leaves it bent by a - asin(sin a / n) (Snell's law); the picture
// moves by the tangent of that.
export function refraction(t: number): number {
  const deviation = (x: number) => {
    const a = Math.atan2(x ** 3, (1 - x ** 4) ** 0.75);
    return Math.tan(a - Math.asin(Math.sin(a) / GLASS_INDEX));
  };
  return deviation(t) / deviation(1);
}

// How much of the band and the shift a panel `w` x `h` gets, 0 to 1: at most
// 22% of its shorter side, so on the short empty bar the bend never reaches
// across its middle (where it would smear the picture into stripes).
export function lensFit(w: number, h: number, edge: number): number {
  return Math.min(1, (Math.min(w, h) * 0.22) / edge);
}

export type Box = { x: number; y: number; w: number; h: number };

// Where the picture seen at (`x`, `y`) comes from, as a shift in CSS px, for
// one piece of glass `box` with corners of `radius`: towards its middle, by
// `shift` at the rim, easing to nothing `edge` px in. Outside the box: none.
export function lensShift(x: number, y: number, box: Box, radius: number, edge: number, shift: number): [number, number] {
  const hx = box.w / 2;
  const hy = box.h / 2;
  if (hx <= 0 || hy <= 0) return [0, 0];
  const r = Math.min(radius, hx, hy);
  const px = x - box.x - hx;
  const py = y - box.y - hy;
  const qx = Math.abs(px) - (hx - r);
  const qy = Math.abs(py) - (hy - r);
  let depth: number;
  let nx = 0;
  let ny = 0;
  if (qx > 0 && qy > 0) {
    const len = Math.hypot(qx, qy);
    depth = r - len;
    nx = qx / len;
    ny = qy / len;
  } else if (qx > qy) {
    depth = r - qx;
    nx = 1;
  } else {
    depth = r - qy;
    ny = 1;
  }
  if (depth < 0) return [0, 0];
  const fit = lensFit(box.w, box.h, edge);
  const bend = refraction(Math.min(1, Math.max(0, 1 - depth / (edge * fit)))) * shift * fit;
  return [-Math.sign(px) * nx * bend, -Math.sign(py) * ny * bend];
}

// `el`'s box in the CSS px of a surface `width` wide whose box on screen is
// `surface`: positions stay true while an opening animation scales them both.
export function boxWithin(surface: Box, width: number, el: Box): Box {
  const scale = surface.w > 0 ? width / surface.w : 0;
  return { x: (el.x - surface.x) * scale, y: (el.y - surface.y) * scale, w: el.w * scale, h: el.h * scale };
}

// The pixels inside a 24-bit BMP as backdrop.rs writes it: no copy, no
// decoding. Rows run bottom to top, blue first, each padded to four bytes.
export function bmpPixels(file: ArrayBuffer): { width: number; height: number; bytes: Uint8Array } | null {
  if (file.byteLength < 54) return null;
  const view = new DataView(file);
  const at = view.getUint32(10, true);
  const width = view.getInt32(18, true);
  const height = view.getInt32(22, true);
  if (view.getUint16(0, true) !== 0x4d42 || view.getUint16(28, true) !== 24 || width <= 0 || height <= 0) return null;
  const size = Math.ceil((width * 3) / 4) * 4 * height;
  return at + size <= file.byteLength ? { width, height, bytes: new Uint8Array(file, at, size) } : null;
}

// How bright a place of the picture is drawn, for its brightness `y` (0 to 1),
// so that the text on it stays readable: under white ink bright places are
// held down, under dark ink dark ones are held up. Places that are fine
// already stay as they are, and a brighter place never ends up darker than
// another: shapes stay.
export const HOLD_DOWN = { from: 0.24, room: 0.5 };
export const HOLD_UP = { from: 0.78, room: 0.24 };
export function held(y: number, darkInk: boolean): number {
  if (darkInk) return y >= HOLD_UP.from ? y : HOLD_UP.from - HOLD_UP.room * (1 - Math.exp(-(HOLD_UP.from - y) / HOLD_UP.room));
  return y <= HOLD_DOWN.from ? y : HOLD_DOWN.from + HOLD_DOWN.room * (1 - Math.exp(-(y - HOLD_DOWN.from) / HOLD_DOWN.room));
}
// A little more colour, for what the blur and `held` take away.
export const SATURATION = 1.1;

// Whether a picture is light enough that dark text reads better on it.
// `mean` is its average brightness, 0 (black) to 255 (white).
export function inkIsDark(mean: number): boolean {
  return mean > 150;
}

// The same while the picture is live: it has to become clearly light or dark
// before the ink changes, so that a video does not make the text flicker.
export function inkStaysDark(mean: number, dark: boolean): boolean {
  return dark ? mean > 130 : mean > 170;
}

// The memory the back end shares with the page (live.rs): a header of numbers
// (the newest frame, the last one taken over, whether the page looks for them
// by itself, a brightness per slot), then the slots. Frame n is in slot n % 3.
export const LIVE = { header: 32, seq: 0, seen: 1, awake: 2, brightness: 3, slots: 3 };
