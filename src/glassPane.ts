// Draws the Glass theme's picture on the graphics card: what is behind the
// bar, softened once per picture, then bent at the panel's rim and at the
// selected row's by one shader. Per frame only a few numbers change, so an
// animating list costs next to nothing. The maths is `lensShift` in glass.ts.
import { BLUR, GLASS_INDEX, HOLD_DOWN, HOLD_UP, SATURATION, LENS_EDGE, LENS_SHIFT, LENS_SPREAD, ROW_EDGE, ROW_SHIFT, ROW_SPREAD, type Box } from "./glass";

// Pixels as the back end hands them over, top row first or last.
export type Picture = { width: number; height: number; bytes: Uint8Array; format: "bgr" | "bgra"; bottomFirst: boolean };
export type Scene = { darkInk: boolean; panel: { w: number; h: number; radius: number }; row: Box & { radius: number } };

// The pane's size and its place in the bar window (CSS px): the window's
// 680 x 460 minus the room kept for the shadow (styles.css).
export const PANE = { x: 12, y: 8, w: 656, h: 452 };

const VERTEX = `#version 300 es
void main() {
  vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
  gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}`;

// One direction of the blur. The first pass also turns the picture the right
// way up and its blue-first bytes around.
const SOFTEN = `#version 300 es
precision highp float;
uniform sampler2D picture;
uniform vec2 size;
uniform vec2 direction;
uniform float sigma;
uniform bool raw;
uniform bool flip;
out vec4 color;
vec3 at(vec2 p) {
  vec2 uv = p / size;
  if (raw && flip) uv.y = 1.0 - uv.y;
  vec3 c = texture(picture, uv).rgb;
  return raw ? c.bgr : c;
}
void main() {
  vec2 here = gl_FragCoord.xy;
  vec3 sum = at(here);
  float total = 1.0;
  int reach = int(ceil(sigma * 2.6));
  // Two pixels per sample: read between them, weighted.
  for (int i = 1; i <= reach; i += 2) {
    float a = float(i), b = a + 1.0;
    float wa = exp(-a * a / (2.0 * sigma * sigma)), wb = exp(-b * b / (2.0 * sigma * sigma));
    float w = wa + wb;
    vec2 off = direction * ((a * wa + b * wb) / w);
    sum += (at(here + off) + at(here - off)) * w;
    total += 2.0 * w;
  }
  color = vec4(sum / total, 1.0);
}`;

const float = (n: number) => (Number.isInteger(n) ? `${n}.0` : String(n));
const vec3 = (v: [number, number, number]) => `vec3(${v.map(float).join(", ")})`;

const BEND = `#version 300 es
precision highp float;
uniform sampler2D picture;
uniform vec2 windowSize;   // CSS px of the picture
uniform vec2 origin;       // the pane's place in it
uniform float ratio;       // canvas px per CSS px
uniform float paneHeight;
uniform vec3 panel;        // width, height, corner radius
uniform vec4 row;          // x, y, width, height
uniform float rowRadius;
uniform bool darkInk;
out vec4 color;

float deviation(float t) {
  float a = atan(t * t * t, pow(max(1.0 - t * t * t * t, 0.0), 0.75));
  return tan(a - asin(sin(a) / ${float(GLASS_INDEX)}));
}

vec2 lens(vec2 p, vec4 box, float radius, float edge, float shift) {
  vec2 half_ = box.zw * 0.5;
  if (min(half_.x, half_.y) <= 0.0) return vec2(0.0);
  float r = min(radius, min(half_.x, half_.y));
  vec2 c = p - box.xy - half_;
  vec2 q = abs(c) - (half_ - r);
  vec2 n;
  float depth;
  if (q.x > 0.0 && q.y > 0.0) {
    float len = length(q);
    depth = r - len;
    n = q / len;
  } else if (q.x > q.y) {
    depth = r - q.x;
    n = vec2(1.0, 0.0);
  } else {
    depth = r - q.y;
    n = vec2(0.0, 1.0);
  }
  if (depth < 0.0) return vec2(0.0);
  float fit = min(1.0, min(box.z, box.w) * 0.22 / edge);
  float t = clamp(1.0 - depth / (edge * fit), 0.0, 1.0);
  return -sign(c) * n * (deviation(t) / deviation(1.0)) * shift * fit;
}

const vec3 LUMA = vec3(0.299, 0.587, 0.114);

// The same as held() in glass.ts.
vec3 readable(vec3 c) {
  float y = dot(c, LUMA);
  if (darkInk) {
    float up = ${float(HOLD_UP.from)} - ${float(HOLD_UP.room)} * (1.0 - exp(-max(${float(HOLD_UP.from)} - y, 0.0) / ${float(HOLD_UP.room)}));
    c += max(up - y, 0.0);
  } else if (y > ${float(HOLD_DOWN.from)}) {
    c *= (${float(HOLD_DOWN.from)} + ${float(HOLD_DOWN.room)} * (1.0 - exp(-(y - ${float(HOLD_DOWN.from)}) / ${float(HOLD_DOWN.room)}))) / y;
  }
  return clamp(mix(vec3(dot(c, LUMA)), c, ${float(SATURATION)}), 0.0, 1.0);
}

// The panel's glass, looked at through the row's.
float seen(vec2 p, vec2 rowShift, int channel, float rowShare, float share) {
  vec2 q = p + rowShift * rowShare;
  q += lens(q, vec4(0.0, 0.0, panel.xy), panel.z, ${float(LENS_EDGE)}, ${float(LENS_SHIFT)}) * share;
  return texture(picture, (q + origin) / windowSize)[channel];
}

void main() {
  vec2 p = vec2(gl_FragCoord.x / ratio, paneHeight - gl_FragCoord.y / ratio);
  if (p.y > panel.y + 1.0) { color = vec4(0.0); return; }
  vec2 rowShift = lens(p, row, rowRadius, ${float(ROW_EDGE)}, ${float(ROW_SHIFT)});
  const vec3 share = ${vec3(LENS_SPREAD)};
  const vec3 rowShare = ${vec3(ROW_SPREAD)};
  color = vec4(readable(vec3(
    seen(p, rowShift, 0, rowShare.r, share.r),
    seen(p, rowShift, 1, rowShare.g, share.g),
    seen(p, rowShift, 2, rowShare.b, share.b))), 1.0);
}`;

type Program = { use: () => void; at: (name: string) => WebGLUniformLocation | null };
type Surface = { texture: WebGLTexture; buffer: WebGLFramebuffer };

export class GlassPane {
  readonly canvas = document.createElement("canvas");
  private gl: WebGL2RenderingContext | null = null;
  private soften!: Program;
  private bend!: Program;
  private source!: WebGLTexture;
  private soft: Surface[] = [];
  private softSize = "";
  private picture: Picture | null = null;
  private last: Scene | null = null;

  // `onRestored`: the graphics card was lost (a driver reset, a sleep) and is back.
  constructor(onRestored: () => void) {
    this.canvas.style.width = `${PANE.w}px`;
    this.canvas.style.height = `${PANE.h}px`;
    this.canvas.addEventListener("webglcontextlost", (e) => {
      e.preventDefault();
      this.gl = null;
    });
    this.canvas.addEventListener("webglcontextrestored", () => {
      this.start();
      if (this.picture?.bytes.length) this.show(this.picture);
      onRestored();
    });
    this.start();
  }

  // False where the page can't draw with the graphics card: the caller falls
  // back to the plain blurred picture.
  get works(): boolean {
    return this.gl !== null;
  }

  private start() {
    const gl = this.canvas.getContext("webgl2", { antialias: false, depth: false, stencil: false, premultipliedAlpha: true, powerPreference: "low-power" });
    if (!gl || gl.isContextLost()) return;
    try {
      this.soften = program(gl, SOFTEN);
      this.bend = program(gl, BEND);
      this.source = texture(gl);
    } catch (e) {
      console.error(e);
      return;
    }
    this.soft = [];
    this.softSize = "";
    gl.bindVertexArray(gl.createVertexArray());
    this.gl = gl;
  }

  // Takes a new picture and softens it; `null` lets it go and clears the pane.
  show(picture: Picture | null) {
    this.picture = picture;
    const gl = this.gl;
    if (!gl) return;
    if (!picture) {
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT);
      return;
    }
    const { width, height } = picture;
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, this.source);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 4);
    const [inner, format] = picture.format === "bgr" ? [gl.RGB8, gl.RGB] : [gl.RGBA8, gl.RGBA];
    gl.texImage2D(gl.TEXTURE_2D, 0, inner, width, height, 0, format, gl.UNSIGNED_BYTE, picture.bytes);
    if (this.softSize !== `${width}x${height}`) {
      for (const s of this.soft) {
        gl.deleteTexture(s.texture);
        gl.deleteFramebuffer(s.buffer);
      }
      try {
        this.soft = [surface(gl, width, height), surface(gl, width, height)];
      } catch {
        return; // `webglcontextrestored` draws it again
      }
      this.softSize = `${width}x${height}`;
    }
    this.soften.use();
    gl.viewport(0, 0, width, height);
    gl.uniform2f(this.soften.at("size"), width, height);
    gl.uniform1f(this.soften.at("sigma"), (BLUR * width) / (PANE.w + 2 * PANE.x));
    gl.uniform1i(this.soften.at("flip"), picture.bottomFirst ? 1 : 0);
    [this.source, this.soft[0].texture].forEach((from, pass) => {
      gl.bindFramebuffer(gl.FRAMEBUFFER, this.soft[pass].buffer);
      gl.bindTexture(gl.TEXTURE_2D, from);
      gl.uniform1i(this.soften.at("raw"), pass === 0 ? 1 : 0);
      gl.uniform2f(this.soften.at("direction"), pass === 0 ? 1 : 0, pass === 0 ? 0 : 1);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    });
    if (this.last) this.draw(this.last);
  }

  // Lets the pixels go and keeps showing what was made of them.
  release() {
    if (this.picture) this.picture = { ...this.picture, bytes: new Uint8Array() };
  }

  draw(scene: Scene) {
    this.last = scene;
    const gl = this.gl;
    if (!gl || !this.picture) return;
    const ratio = window.devicePixelRatio || 1;
    const w = Math.round(PANE.w * ratio);
    const h = Math.round(PANE.h * ratio);
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
    }
    const { panel, row } = scene;
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.viewport(0, 0, w, h);
    this.bend.use();
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, this.soft[1].texture);
    const wide = PANE.w + 2 * PANE.x;
    gl.uniform2f(this.bend.at("windowSize"), wide, (wide * this.picture.height) / this.picture.width);
    gl.uniform2f(this.bend.at("origin"), PANE.x, PANE.y);
    gl.uniform1f(this.bend.at("ratio"), ratio);
    gl.uniform1f(this.bend.at("paneHeight"), PANE.h);
    gl.uniform3f(this.bend.at("panel"), panel.w, panel.h, panel.radius);
    gl.uniform4f(this.bend.at("row"), row.x, row.y, row.w, row.h);
    gl.uniform1f(this.bend.at("rowRadius"), row.radius);
    gl.uniform1i(this.bend.at("darkInk"), scene.darkInk ? 1 : 0);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }
}

// WebGL hands out nothing when the graphics card has just been lost.
function given<T>(made: T | null): T {
  if (made === null) throw new Error("glass: the graphics card is gone");
  return made;
}

function program(gl: WebGL2RenderingContext, fragment: string): Program {
  const made = given(gl.createProgram());
  for (const [kind, text] of [[gl.VERTEX_SHADER, VERTEX], [gl.FRAGMENT_SHADER, fragment]] as const) {
    const shader = given(gl.createShader(kind));
    gl.shaderSource(shader, text);
    gl.compileShader(shader);
    gl.attachShader(made, shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) throw new Error(`glass: ${gl.getShaderInfoLog(shader)}`);
  }
  gl.linkProgram(made);
  if (!gl.getProgramParameter(made, gl.LINK_STATUS)) throw new Error(`glass: ${gl.getProgramInfoLog(made)}`);
  const places = new Map<string, WebGLUniformLocation | null>();
  return {
    use: () => gl.useProgram(made),
    at: (name) => {
      if (!places.has(name)) places.set(name, gl.getUniformLocation(made, name));
      return places.get(name) ?? null;
    },
  };
}

function texture(gl: WebGL2RenderingContext): WebGLTexture {
  const made = given(gl.createTexture());
  gl.bindTexture(gl.TEXTURE_2D, made);
  for (const [what, how] of [
    [gl.TEXTURE_MIN_FILTER, gl.LINEAR], [gl.TEXTURE_MAG_FILTER, gl.LINEAR],
    [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE], [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE],
  ]) gl.texParameteri(gl.TEXTURE_2D, what, how);
  return made;
}

function surface(gl: WebGL2RenderingContext, width: number, height: number): Surface {
  const made = texture(gl);
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, width, height, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
  const buffer = given(gl.createFramebuffer());
  gl.bindFramebuffer(gl.FRAMEBUFFER, buffer);
  gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, made, 0);
  return { texture: made, buffer };
}
