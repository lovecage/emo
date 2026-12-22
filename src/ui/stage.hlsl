// The rings (docs/window.md, *The rings*). build.rs compiles this; gpu.rs draws with it.

cbuffer Stage : register(b0) {
    float2 size;    // the window, in pixels; every length here is in pixels
    float2 centre;
    float unit;     // one unit of the rings' drawing
    float part;     // how far the newest ring is on its way to the next one's place, 0 to 1
    float reverb;
    float bass;
    float4 bg;
    float4 one;
    float4 two;
    float2 top;     // where the picture fades in from the window's colour, and where it's whole
    float2 sink;    // where it starts to fade out again, and where it's gone
    float reach;    // the share of the rings shown
    float rows;
    float seed;
    float spare;
};
Texture2D<float> heights : register(t0);

static const uint COLS = 360;
static const float WIDE = 79.0;
static const float PI = 3.14159265;
// Rows to a ring's step outwards, the first ring's radius, the step, and the swell of a loud sound.
static const float ROWS_A_RING = 1.6;
static const float FIRST = 74.0;
static const float STEP = 8.2;
static const float SWELL = 40.0;

struct Line {
    float4 pos : SV_Position;
    float radius : A;
    float steep : B;
    float fade : C;
    float width : D;
    float4 ink : E;
};

// A row between its values, on a smooth curve through them.
float height(int row, float u) {
    float p = saturate(u) * WIDE;
    int i = (int)p;
    float t = p - i;
    float a = heights.Load(int3(max(i - 1, 0), row, 0));
    float b = heights.Load(int3(i, row, 0));
    float c = heights.Load(int3(min(i + 1, 79), row, 0));
    float d = heights.Load(int3(min(i + 2, 79), row, 0));
    float h = 0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t + (3.0 * b - a - 3.0 * c + d) * t * t * t);
    return max(h, 0.0);
}

// A ring's radius at `turn`, 0 to 1 from the bottom: the bass at the bottom, the treble at the top,
// the left ear on one side and the right on the other.
float radius(int row, float turn, float base, float swell) {
    float h = height(row, 0.5 + (turn > 0.5 ? turn - 1.0 : turn));
    return base + swell * 0.85 * h * h;
}

// Each ring is a disc in the dark of the window with a bright edge, drawn from the outermost in.
Line vsRing(uint v : SV_VertexID, uint instance : SV_InstanceID) {
    Line o = (Line)0;
    int row = (int)rows - 1 - (int)instance;
    float ring = (row == 0 ? 0.0 : row - 1 + part) / ROWS_A_RING;
    float count = (5.0 + 20.0 * reverb) * reach;
    if (ring >= count) {
        o.pos = float4(0, 0, 0, -1);
        return o;
    }
    float base = (FIRST + ring * STEP) * unit;
    float swell = SWELL * unit * (0.45 + 0.55 * exp(-ring / (3.0 + 16.0 * reverb)));
    float turn = (v >> 1) / (float)COLS;
    float next = 1.0 / COLS;
    float r0 = radius(row, turn, base, swell);
    float r1 = radius(row, frac(turn + next), base, swell);
    float angle = PI / 2 - turn * 2 * PI;
    float2 p = centre + ((v & 1) ? 0.0 : r0 + 12.0 * unit) * float2(cos(angle), sin(angle));
    o.radius = r0;
    o.steep = (r1 - r0) / (next * 2 * PI * r0);
    o.fade = pow(1.0 - ring / count, 1.1);
    o.width = (0.8 + o.fade) * unit;
    o.ink = float4(lerp(lerp(one.rgb, 1.0, 0.35), two.rgb, saturate(ring / (count * 0.7))), o.fade);
    o.pos = float4(p.x / size.x * 2 - 1, 1 - p.y / size.y * 2, 0, 1);
    return o;
}

// The picture sinks into the window's colour under the title bar and above the names.
float shown(float y) {
    return smoothstep(top.x, top.y, y) * (1.0 - smoothstep(sink.x, sink.y, y));
}

float4 psRing(Line i) : SV_Target {
    float away = (i.radius - length(i.pos.xy - centre)) / sqrt(1.0 + i.steep * i.steep);
    float disc = saturate(away + 0.5);
    float ink = saturate(i.width * 0.5 + 0.5 - abs(away)) * i.ink.a;
    float3 c = lerp(lerp(bg.rgb, two.rgb, 0.045 * i.fade) * disc, i.ink.rgb, ink);
    float a = disc * (1 - ink) + ink;
    float g = away / unit;
    c += i.ink.rgb * i.ink.a * 0.13 * exp(-g * g / 30.0);
    return float4(lerp(bg.rgb * a, c, shown(i.pos.y)), a);
}

float4 vsAll(uint v : SV_VertexID) : SV_Position {
    return float4(v == 1 ? 3 : -1, v == 2 ? -3 : 1, 0, 1);
}

float hash(float2 p) {
    p = frac(p * float2(443.897, 441.423));
    p += dot(p, p.yx + 19.19);
    return frac(p.x * p.y);
}

// The light behind the rings, brighter with the bass.
float4 psSky(float4 pos : SV_Position) : SV_Target {
    float near = saturate(1 - length(pos.xy - centre) / (253.0 * unit));
    float light = (0.12 + 0.24 * bass) * near * near * (3 - 2 * near) * 0.8;
    float3 c = lerp(bg.rgb, two.rgb, light * shown(pos.y));
    // Less than one step of noise, so the dark has no bands.
    c += (hash(pos.xy + seed) - 0.5) * 1.5 / 255.0 * step(0.0001, light);
    return float4(c, 1);
}
