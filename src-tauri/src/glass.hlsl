// The Glass theme's pane, drawn by glass_layer.rs under the bar's page while
// its picture is live. The same glass as src/glassPane.ts draws for the still
// picture: the constants are those of src/glass.ts, and a page test compares them.

static const float BLUR = 5.5;
static const float RIM_BLUR = 1.3;
static const float CLEAR = 18.0;
static const float VEIL = 0.22;
static const float LIGHT = 1.1;
static const float LENS_EDGE = 44.0;
static const float LENS_SHIFT = 52.0;
static const float ROW_EDGE = 14.0;
static const float ROW_SHIFT = 11.0;
static const float GLASS_INDEX = 1.5;
static const float3 LENS_SPREAD = float3(1.07, 1.0, 0.94);
static const float3 ROW_SPREAD = float3(1.1, 1.0, 0.91);
static const float2 HOLD_DOWN = float2(0.24, 0.5);
static const float2 HOLD_UP = float2(0.78, 0.24);
static const float SATURATION = 1.1;

// The middle, where Windows' own backdrop shows: how far in from the rim the
// captured picture gives way to it, and the tint over it for the text, which
// has to do there what `readable` does at the rim.
static const float2 GIVE_WAY = float2(9.0, 26.0);
static const float MIDDLE_VEIL = 0.36;

Texture2D first : register(t0);
Texture2D second : register(t1);
SamplerState smooth_ : register(s0);

cbuffer Scene : register(b0) {
    float2 windowSize; // CSS px
    float ratio;       // screen px per CSS px
    float darkInk;
    float4 place;      // the panel on the window: left, top, scale, opacity
    float4 panel;      // width, height, corner radius, -
    float4 row;        // x, y, width, height
    float rowRadius;
    float3 unused0;
    float2 origin;     // the panel's own place, which the picture is seen from
    float2 unused1;
};

cbuffer Soften : register(b1) {
    float2 step_; // one pixel along the blur's direction, 0 to 1
    float sigma;  // screen px
    float unused2;
};

float4 corners(uint n : SV_VertexID) : SV_Position {
    float2 p = float2((n << 1) & 2, n & 2);
    return float4(p * float2(2, -2) + float2(-1, 1), 0, 1);
}

// Two pixels per sample: read between them, weighted.
float4 soften(float4 at : SV_Position) : SV_Target {
    float2 size;
    first.GetDimensions(size.x, size.y);
    float2 here = at.xy / size;
    float3 sum = first.SampleLevel(smooth_, here, 0).rgb;
    float total = 1.0;
    int reach = (int)ceil(sigma * 2.6);
    for (int i = 1; i <= reach; i += 2) {
        float a = i, b = a + 1.0;
        float wa = exp(-a * a / (2.0 * sigma * sigma)), wb = exp(-b * b / (2.0 * sigma * sigma));
        float w = wa + wb;
        float2 off = step_ * ((a * wa + b * wb) / w);
        sum += (first.SampleLevel(smooth_, here + off, 0).rgb + first.SampleLevel(smooth_, here - off, 0).rgb) * w;
        total += 2.0 * w;
    }
    return float4(sum / total, 1.0);
}

// Lets a pixel through only where the two pictures differ; counted, not looked at.
float4 differ(float4 at : SV_Position) : SV_Target {
    int3 p = int3(at.xy, 0);
    if (all(first.Load(p).rgb == second.Load(p).rgb)) discard;
    return 1;
}

// The average of a picture, for a target of one pixel.
float4 average(float4 at : SV_Position) : SV_Target {
    float3 sum = 0;
    for (int y = 0; y < 16; y++)
        for (int x = 0; x < 16; x++) sum += first.SampleLevel(smooth_, (float2(x, y) + 0.5) / 16.0, 0).rgb;
    return float4(sum / 256.0, 1.0);
}

float deviation(float t) {
    float a = atan2(t * t * t, pow(max(1.0 - t * t * t * t, 0.0), 0.75));
    return tan(a - asin(sin(a) / GLASS_INDEX));
}

struct Glass { float depth; float2 out_; float2 lit; float2 shift; };

Glass glass(float2 p, float4 box, float radius, float edge, float shift) {
    Glass g;
    g.depth = -1000.0;
    g.out_ = g.lit = g.shift = 0;
    float2 half_ = box.zw * 0.5;
    if (min(half_.x, half_.y) <= 0.0) return g;
    float r = min(radius, min(half_.x, half_.y));
    float2 c = p - box.xy - half_;
    float2 q = abs(c) - (half_ - r);
    float2 n;
    if (q.x > 0.0 && q.y > 0.0) {
        float len = length(q);
        g.depth = r - len;
        n = q / len;
    } else if (q.x > q.y) {
        g.depth = r - q.x;
        n = float2(1.0, 0.0);
    } else {
        g.depth = r - q.y;
        n = float2(0.0, 1.0);
    }
    n *= sign(c);
    g.out_ = n;
    g.lit = normalize(n + 0.75 * c / half_);
    if (g.depth < 0.0) return g;
    float fit = min(1.0, min(box.z, box.w) * 0.22 / edge);
    float t = clamp(1.0 - g.depth / (edge * fit), 0.0, 1.0);
    g.shift = -n * (deviation(t) / deviation(1.0)) * shift * fit;
    return g;
}

static const float3 LUMA = float3(0.299, 0.587, 0.114);

float3 readable(float3 c) {
    float y = dot(c, LUMA);
    if (darkInk > 0.5) {
        float up = HOLD_UP.x - HOLD_UP.y * (1.0 - exp(-max(HOLD_UP.x - y, 0.0) / HOLD_UP.y));
        c += max(up - y, 0.0);
    } else if (y > HOLD_DOWN.x) {
        c *= (HOLD_DOWN.x + HOLD_DOWN.y * (1.0 - exp(-(y - HOLD_DOWN.x) / HOLD_DOWN.y))) / y;
    }
    return saturate(lerp(dot(c, LUMA).xxx, c, SATURATION));
}

// first: soft, second: nearly as it is.
float3 seen(float2 p, float2 rowShift, float softness, float rowShare, float share) {
    float2 q = p + rowShift * rowShare;
    q += glass(q, float4(0, 0, panel.xy), panel.z, LENS_EDGE, LENS_SHIFT).shift * share;
    float2 uv = (q + origin) / windowSize;
    return lerp(second.SampleLevel(smooth_, uv, 0).rgb, first.SampleLevel(smooth_, uv, 0).rgb, softness);
}

static const float2 FROM = float2(-0.5547, -0.8321);

float3 edged(float3 c, Glass g, float3 around, float strength, float width) {
    if (g.depth < 0.0) return c;
    float facing = dot(g.lit, FROM);
    float near_ = pow(max(facing, 0.0), 2.2), far_ = pow(max(-facing, 0.0), 3.0);
    float l = max(g.depth - 0.35, 0.0) / (1.15 * width);
    float line_ = exp(-l * l);
    float glow = exp(-g.depth / (7.0 * width));
    float b = (g.depth - 6.0 * width) / (5.0 * width);
    c *= 1.0 - exp(-b * b) * (0.10 + 0.16 * far_) * (darkInk > 0.5 ? 0.4 : 1.0);
    float3 light = lerp(1.0, saturate(around * 1.5 + 0.2), 0.4);
    float amount = line_ * (0.20 + 0.85 * near_ + 0.55 * far_) + glow * (0.16 * near_ + 0.22 * far_);
    return lerp(c, light, saturate(amount * strength));
}

// Colour laid over what is below: `over` holds colour times cover, and cover.
void lay(inout float4 over, float3 c, float cover) {
    over = float4(lerp(over.rgb, c, cover), lerp(over.a, 1.0, cover));
}

// The light and shade of `edged`, laid over instead of worked in.
void edge_over(inout float4 over, Glass g, float strength, float width) {
    if (g.depth < 0.0) return;
    float facing = dot(g.lit, FROM);
    float near_ = pow(max(facing, 0.0), 2.2), far_ = pow(max(-facing, 0.0), 3.0);
    float l = max(g.depth - 0.35, 0.0) / (1.15 * width);
    float b = (g.depth - 6.0 * width) / (5.0 * width);
    lay(over, 0.0, exp(-b * b) * (0.10 + 0.16 * far_) * (darkInk > 0.5 ? 0.4 : 1.0));
    float amount = exp(-l * l) * (0.20 + 0.85 * near_ + 0.55 * far_) + exp(-g.depth / (7.0 * width)) * (0.16 * near_ + 0.22 * far_);
    lay(over, 1.0, saturate(amount * strength));
}

float4 bend(float4 at : SV_Position) : SV_Target {
    float2 p = (at.xy / ratio - place.xy) / place.z;
    Glass pane = glass(p, float4(0, 0, panel.xy), panel.z, LENS_EDGE, LENS_SHIFT);
    float cover = saturate(pane.depth * place.z * ratio + 0.5) * place.w;
    if (cover <= 0.0) return 0;
    pane.depth = max(pane.depth, 0.0);
    bool dark = darkInk > 0.5;
    Glass piece = glass(p, row, rowRadius, ROW_EDGE, ROW_SHIFT);
    float inside = smoothstep(3.0, CLEAR, pane.depth);
    float3 c = float3(
        seen(p, piece.shift, inside, ROW_SPREAD.r, LENS_SPREAD.r).r,
        seen(p, piece.shift, inside, ROW_SPREAD.g, LENS_SPREAD.g).g,
        seen(p, piece.shift, inside, ROW_SPREAD.b, LENS_SPREAD.b).b);
    float3 around = first.SampleLevel(smooth_, (p + pane.out_ * 6.0 + origin) / windowSize, 0).rgb;
    float text = smoothstep(1.0, 20.0, pane.depth);
    c = lerp(c, readable(c), text);
    c = lerp(c, dark ? float3(1, 1, 1) : float3(0.078, 0.086, 0.11), VEIL * lerp(0.35, 1.0, text));
    if (piece.depth > -900.0) {
        if (piece.depth < 0.0) {
            Glass below = glass(p - float2(0.0, 2.0), row, rowRadius, ROW_EDGE, 0.0);
            float s = max(-below.depth, 0.0) / 5.0;
            c *= 1.0 - (dark ? 0.09 : 0.24) * exp(-s * s);
        } else {
            c = dark ? c * 0.94 : lerp(c, 1.0, 0.13);
            c = edged(c, piece, c, LIGHT * (dark ? 0.9 : 0.62), 0.7);
        }
    }
    c = edged(c, pane, around, LIGHT, 1.0);
    if (dark) {
        float s = pane.depth / 0.8;
        c *= 1.0 - 0.16 * exp(-s * s);
    }
    float4 over = 0;
    lay(over, dark ? float3(1, 1, 1) : float3(0.078, 0.086, 0.11), MIDDLE_VEIL);
    if (piece.depth > -900.0) {
        if (piece.depth < 0.0) {
            float s = max(-glass(p - float2(0.0, 2.0), row, rowRadius, ROW_EDGE, 0.0).depth, 0.0) / 5.0;
            lay(over, 0.0, (dark ? 0.09 : 0.24) * exp(-s * s));
        } else {
            lay(over, dark ? 0.0 : 1.0, dark ? 0.06 : 0.13);
            edge_over(over, piece, LIGHT * (dark ? 0.9 : 0.62), 0.7);
        }
    }
    float middle = smoothstep(GIVE_WAY.x, GIVE_WAY.y, pane.depth);
    return lerp(float4(saturate(c), 1.0), over, middle) * cover;
}
