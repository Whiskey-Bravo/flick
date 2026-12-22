import { describe, it, expect } from "vitest";
import hlsl from "../src-tauri/src/glass.hlsl?raw";
import layer from "../src-tauri/src/glass_layer.rs?raw";
import * as glass from "./glass";
import { LENS_EDGE, LENS_SHIFT, bmpPixels, boxWithin, held, inkIsDark, inkStaysDark, lensFit, lensShift, refraction } from "./glass";

describe("glass", () => {
  const box = { x: 0, y: 0, w: 656, h: 430 };
  const at = (x: number, y: number) => lensShift(x, y, box, 22, LENS_EDGE, LENS_SHIFT);

  it("leaves the middle of the panel and everything outside it alone", () => {
    for (const [x, y] of [[328, 215], [LENS_EDGE + 1, 215], [328, 430 - LENS_EDGE - 1], [-1, 215], [328, 431], [1, 1]]) {
      expect(at(x, y).map(Math.abs)).toEqual([0, 0]);
    }
  });

  it("pulls the rim's picture in from further inside", () => {
    expect(at(0, 215)[0]).toBeCloseTo(LENS_SHIFT, 5);
    expect(at(656, 215)[0]).toBeCloseTo(-LENS_SHIFT, 5);
    expect(at(328, 0)[1]).toBeCloseTo(LENS_SHIFT, 5);
    expect(at(328, 430)[1]).toBeCloseTo(-LENS_SHIFT, 5);
    expect(Math.abs(at(328, 0)[0])).toBe(0);
  });

  it("eases off smoothly towards the inside", () => {
    const shifts = [0, 4, 8, 16, 30, 50].map((x) => at(x, 215)[0]);
    for (let i = 1; i < shifts.length; i++) expect(shifts[i]).toBeLessThan(shifts[i - 1]);
    expect(shifts[shifts.length - 1]).toBeGreaterThanOrEqual(0);
  });

  it("bends a corner along its diagonal", () => {
    const [x, y] = at(8, 8);
    expect(x).toBeGreaterThan(0);
    expect(x).toBeCloseTo(y, 6);
  });

  it("bends a row where the row is, and nothing without one", () => {
    const row = { x: 6, y: 100, w: 644, h: 44 };
    expect(lensShift(300, 100, row, 16, 14, 11)[1]).toBeGreaterThan(5);
    expect(lensShift(300, 122, row, 16, 14, 11).map(Math.abs)).toEqual([0, 0]);
    expect(lensShift(300, 99, row, 16, 14, 11).map(Math.abs)).toEqual([0, 0]);
    expect(lensShift(0, 0, { x: 0, y: 0, w: 0, h: 0 }, 16, 14, 11)).toEqual([0, 0]);
  });

  it("bends like a rounded glass edge: nothing inside, steep at the rim", () => {
    expect(refraction(0)).toBe(0);
    expect(refraction(1)).toBe(1);
    expect(refraction(0.5)).toBeLessThan(0.06);
    expect(refraction(0.8)).toBeGreaterThan(0.15);
    const ts = [0, 0.2, 0.4, 0.6, 0.8, 0.9, 0.95, 1];
    for (let i = 1; i < ts.length; i++) expect(refraction(ts[i])).toBeGreaterThan(refraction(ts[i - 1]));
  });

  it("gives a short panel a thinner, gentler edge", () => {
    expect(lensFit(656, 430, LENS_EDGE)).toBe(1);
    expect(lensFit(656, 64, LENS_EDGE)).toBeCloseTo((64 * 0.22) / LENS_EDGE, 5);
    expect(lensFit(0, 0, LENS_EDGE)).toBe(0);
  });

  it("is the same glass in the live layer's shader", () => {
    const names = ["BLUR", "RIM_BLUR", "CLEAR", "VEIL", "LIGHT", "LENS_EDGE", "LENS_SHIFT", "ROW_EDGE", "ROW_SHIFT", "GLASS_INDEX", "SATURATION"] as const;
    for (const name of names) expect([name, Number(new RegExp(`float ${name} = ([0-9.]+);`).exec(hlsl)?.[1])]).toEqual([name, glass[name]]);
    const list = (name: string) => new RegExp(`${name} = float\\d\\((.*)\\);`).exec(hlsl)?.[1].split(",").map(Number);
    expect(list("LENS_SPREAD")).toEqual(glass.LENS_SPREAD);
    expect(list("ROW_SPREAD")).toEqual(glass.ROW_SPREAD);
    expect(list("HOLD_DOWN")).toEqual([glass.HOLD_DOWN.from, glass.HOLD_DOWN.room]);
    expect(list("HOLD_UP")).toEqual([glass.HOLD_UP.from, glass.HOLD_UP.room]);
    for (const name of ["BLUR", "RIM_BLUR"] as const) expect(layer).toContain(`const ${name}: f32 = ${glass[name]};`);
  });

  it("places a row in the panel's own pixels while both are scaled", () => {
    // The opening animation has the panel at 92%.
    const panel = { x: 38, y: 20, w: 656 * 0.92, h: 400 * 0.92 };
    const row = { x: 38 + 6 * 0.92, y: 20 + 61 * 0.92, w: 644 * 0.92, h: 44 * 0.92 };
    const at = boxWithin(panel, 656, row);
    for (const [got, want] of [[at.x, 6], [at.y, 61], [at.w, 644], [at.h, 44]]) expect(got).toBeCloseTo(want, 6);
    expect(boxWithin({ x: 0, y: 0, w: 0, h: 0 }, 0, row).w).toBe(0);
  });

  it("reads the pixels of the back end's picture where they lie", () => {
    // 3 x 2, 24 bits, rows padded to 12 bytes: as bmp_from_bgra writes it.
    const file = new ArrayBuffer(54 + 24);
    const view = new DataView(file);
    view.setUint16(0, 0x4d42, true);
    view.setUint32(10, 54, true);
    view.setInt32(18, 3, true);
    view.setInt32(22, 2, true);
    view.setUint16(28, 24, true);
    view.setUint8(54, 7);
    const got = bmpPixels(file);
    expect([got?.width, got?.height, got?.bytes.length, got?.bytes[0]]).toEqual([3, 2, 24, 7]);
    // Cut short, or no picture at all.
    expect(bmpPixels(file.slice(0, 70))).toBeNull();
    expect(bmpPixels(new ArrayBuffer(0))).toBeNull();
    view.setUint16(28, 32, true);
    expect(bmpPixels(file)).toBeNull();
  });

  it("holds bright places down under white ink and dark ones up under dark ink", () => {
    expect([held(0, false), held(0.2, false), held(0.9, true), held(1, true)]).toEqual([0, 0.2, 0.9, 1]);
    // Never brighter (or darker) than leaves the text readable, and in the same order as before.
    expect(held(1, false)).toBeLessThan(0.65);
    expect(held(0, true)).toBeGreaterThan(0.54);
    for (const ink of [false, true]) {
      for (let y = 0.02; y <= 1; y += 0.02) expect(held(y, ink)).toBeGreaterThan(held(y - 0.02, ink));
    }
  });

  it("keeps the ink of a live picture until it is clearly light or dark", () => {
    expect([inkStaysDark(160, false), inkStaysDark(171, false)]).toEqual([false, true]);
    expect([inkStaysDark(140, true), inkStaysDark(130, true)]).toEqual([true, false]);
    // Whatever the still picture chose is kept by the same picture live.
    for (const mean of [150, 151]) expect(inkStaysDark(mean, inkIsDark(mean))).toBe(inkIsDark(mean));
  });

  it("writes in dark ink only on a light picture", () => {
    expect(inkIsDark(240)).toBe(true);
    expect(inkIsDark(151)).toBe(true);
    expect(inkIsDark(150)).toBe(false);
    expect(inkIsDark(20)).toBe(false);
  });
});
