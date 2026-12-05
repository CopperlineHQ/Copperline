// SPDX-License-Identifier: GPL-3.0-or-later
//
// Domestic TV preset: the picture an Amiga gave through its RF modulator
// or composite output on a living-room set, rather than on the RGB-fed
// 1084. The composite signal path softens detail and runs colour past its
// edges, the beam swells on bright lines until it all but closes the gap
// between them, a slot mask breaks up the phosphor stripes, and light
// scattered in the thick face glass haloes anything bright. The tube face
// is the same bowed glass the CRT preset draws, so either bezel fits it,
// and the raster stays rectilinear on it. Everything fades in together
// with the one strength knob.
//
// The block between the two "shared contract" markers below is the
// Copperline window-shader contract, byte-identical in every preset and
// pinned by a test: a custom .wgsl must declare exactly these bindings
// and both entry points. Everything after it is this preset's own look.

// --- begin shared contract ---

struct CrtUniforms {
    // Display sub-rect of src_tex in UV space: xy origin, zw size. The
    // status bar sits below the display in the same texture and must
    // never be sampled, so all sampling goes through this rect.
    src_rect: vec4<f32>,
    // xy: viewport size in physical pixels.
    // zw: source display region in texels.
    size: vec4<f32>,
    // x: effect strength, 0 (no-op) to 1 (full).
    // y: scanline count across the display height.
    // z: mask kind. w: curvature.
    params: vec4<f32>,
    // x: vignette, 0 to 1, zero for a custom shader. y: hi-res pixels
    // across the display rect, for every shader. zw: reserved.
    params2: vec4<f32>,
};

// All three bindings are FRAGMENT-visibility only: vs_main cannot read
// them, so a custom shader must do all its work in fs_main.
@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_samp: sampler;
@group(0) @binding(2) var<uniform> u: CrtUniforms;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VOut {
    // Fullscreen triangle: the viewport restricts it to the display rect.
    let tc = vec2<f32>(f32((idx << 1u) & 2u), f32(idx & 2u));
    var out: VOut;
    out.uv = tc;
    out.pos = vec4<f32>(tc * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    return out;
}

// Sample the display region only.
//
// The clamp is inset by half a texel on every side, not to the edge of
// src_rect: a linear sample taken exactly on the boundary is a 50/50 blend
// with the texel on the far side, which for the bottom edge is the status
// bar's first row. That reaches the picture whenever the display rect is
// magnified (the last fragment row lands past the last texel centre) or a
// preset warps a coordinate off the face. Inset, the worst case is the
// outermost texel's own centre. src_rect.zw / size.zw is one texel in UV.
fn sample_display(uv: vec2<f32>) -> vec4<f32> {
    let half_texel = 0.5 * u.src_rect.zw / max(u.size.zw, vec2<f32>(1.0));
    let lo = u.src_rect.xy + half_texel;
    let hi = u.src_rect.xy + u.src_rect.zw - half_texel;
    let tc = clamp(u.src_rect.xy + uv * u.src_rect.zw, lo, hi);
    return textureSample(src_tex, src_samp, tc);
}

// --- end shared contract ---

const TAU: f32 = 6.283185307179586;
const SQRT_2: f32 = 1.4142135623730951;
const GOLDEN_ANGLE: f32 = 2.399963229728653;

// Composite video. The set has to pull luma and chroma apart again from
// one signal: the trap that notches the 4.43 MHz colour subcarrier out of
// the luma leaves it about 3 MHz of bandwidth, and the PAL decoder's two
// colour-difference channels about 1 MHz. A Gaussian low-pass whose -3 dB
// point is at f spreads by sqrt(ln 2) / (2 pi f) = 0.1325 / f, which at
// 70 ns per hi-res pixel is 0.63 pixels for luma and 1.9 for chroma: fine
// detail softens a little, and colour runs a couple of pixels past the
// edge of what it belongs to.
const LUMA_SIGMA: f32 = 0.63;
const CHROMA_SIGMA: f32 = 1.9;
// Taps each side of the centre, one hi-res pixel apart: past two chroma
// spreads the weight is down to a tenth of the centre's.
const TAPS: i32 = 4;
// The set decodes luma and colour difference from the gamma-encoded
// signal, not from light, so the bleed is worked on R'G'B' and the result
// turned back into the linear light the texture hands the shader.
const VIDEO_GAMMA: f32 = 2.2;

// The beam's spot, in emulated lines: a Gaussian whose spread grows with
// the drive on its gun, so dim lines are thin with dark gaps between them
// and bright lines swell until they all but meet -- the scanlines of a
// domestic set come and go with the picture. Each gun drives its own
// beam, so the spread follows each channel. The spot carries constant
// energy (each line's Gaussian has unit area), so widening redistributes
// light along the line pitch rather than adding any: on average a line is
// as bright as its signal, thin or swollen.
const BEAM_DIM: f32 = 0.20;
const BEAM_BRIGHT: f32 = 0.42;

// Slot mask: the face of a domestic tube, coarser and more broken up
// than a monitor's grille. RGB phosphor stripes in triads, as in the
// grille, but cut into slots by a dark web one row in every SLOT_ROWS,
// with neighbouring triads' slots staggered by half a slot. Keyed to
// physical pixels of the display rect like the other presets' masks.
const MASK_DIM: f32 = 0.5;
const SLOT_ROWS: i32 = 4;
const WEB_DIM: f32 = 0.6;
// The triad passes (1 + 2 MASK_DIM) / 3 = 0.67 of the light and the web
// another (SLOT_ROWS - 1 + WEB_DIM) / SLOT_ROWS = 0.9 of that, 0.6 in
// all. The boost lifts it back to 0.84 and the halation below adds a
// little more, close to the other presets' brightness.
const MASK_BOOST: f32 = 1.4;

// Halation: light from the phosphor scatters inside the thick face glass
// and comes back out a few millimetres away, a soft glow around anything
// bright. Gathered from HALO_TAPS samples on a golden-angle spiral over a
// disc HALO_RADIUS hi-res pixels across (about 2% of the screen width),
// Gaussian-weighted, and turned per pixel so that so few taps leave a fine
// grain instead of ghost copies of a bright edge. HALATION is the share of
// the light that comes back out this way. It lifts thin dark detail on a
// bright field as much as it glows around a bright object on a dark one,
// so it stays a few percent: enough to glow, not enough to grey the black
// strokes of text on a white screen.
const HALO_TAPS: i32 = 16;
const HALO_RADIUS: f32 = 14.0;
const HALATION: f32 = 0.07;

// The tube face, exactly as the CRT preset draws it -- see crt.wgsl for
// the derivation. Both bezels open to this outline, and a test pins
// CORNER_RADIUS to `crt_shader::FACE_CORNER_RADIUS` like crt.wgsl's.
const CORNER_RADIUS: f32 = 0.0826;
// Room light on the glass: black on the face is never quite black.
const GLASS_GLOW: f32 = 0.01;

fn warp(uv: vec2<f32>, k: f32, aspect: f32) -> vec2<f32> {
    let c = uv * 2.0 - vec2<f32>(1.0);
    let r2 = c.x * c.x + c.y * c.y * aspect * aspect;
    let bowed = c * (1.0 + k * r2 * 0.25);
    let m = vec2<f32>(1.0 + k * 0.25, 1.0 + k * 0.25 * aspect * aspect);
    return (bowed / m) * 0.5 + vec2<f32>(0.5);
}

// The Gauss error function, which WGSL lacks: Abramowitz and Stegun
// 7.1.26, within 1.5e-7 of the true value.
fn erf3(x: vec3<f32>) -> vec3<f32> {
    let a = abs(x);
    let t = vec3<f32>(1.0) / (vec3<f32>(1.0) + 0.3275911 * a);
    let poly = t * (0.254829592 + t * (-0.284496736 + t * (1.421413741
        + t * (-1.453152027 + t * 1.061405429))));
    return sign(x) * (vec3<f32>(1.0) - poly * exp(-a * a));
}

// The beam profile averaged over a fragment's height, not read at its
// centre. `t` is the fragment centre in lines, with line centres on whole
// numbers; `foot` is the fragment's height in lines. A spot this narrow,
// point-sampled, aliases once a pixel row covers most of a line: the
// samples drift from beam centres to the gaps between them and back down
// the screen, painting wide bands over a flat picture. Each line's unit
// Gaussian averaged over the row is a difference of two error functions,
// summed over the lines near enough to reach it. Once a row spans a whole
// line the average is the line pitch's mean, flat, which is what a pixel
// that size shows; magnified, it tends to the point sample.
fn beam_profile(t: f32, foot: f32, sigma: vec3<f32>) -> vec3<f32> {
    let e = t - round(t);
    let k = vec3<f32>(1.0) / (sigma * SQRT_2);
    var sum = vec3<f32>(0.0);
    for (var j = -2; j <= 2; j++) {
        let c = e - f32(j);
        sum += erf3((c + 0.5 * foot) * k) - erf3((c - 0.5 * foot) * k);
    }
    return sum * (0.5 / foot);
}

fn to_video(light: vec3<f32>) -> vec3<f32> {
    return pow(max(light, vec3<f32>(0.0)), vec3<f32>(1.0 / VIDEO_GAMMA));
}

fn to_light(video: vec3<f32>) -> vec3<f32> {
    return pow(max(video, vec3<f32>(0.0)), vec3<f32>(VIDEO_GAMMA));
}

// PAL's luma and scaled colour-difference signals, and back.
fn rgb_to_yuv(c: vec3<f32>) -> vec3<f32> {
    let y = dot(c, vec3<f32>(0.299, 0.587, 0.114));
    return vec3<f32>(y, 0.492111 * (c.b - y), 0.877283 * (c.r - y));
}

fn yuv_to_rgb(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        c.x + 1.139883 * c.z,
        c.x - 0.394642 * c.y - 0.580622 * c.z,
        c.x + 2.032062 * c.y,
    );
}

// One hi-res pixel, in the display rect's uv. The Rust side passes how
// many the rect spans in params2.y, which the presentation texture's own
// texel count cannot tell: the window supersamples it on a high-density
// screen.
fn hires_step() -> f32 {
    return 1.0 / max(u.params2.y, 1.0);
}

// The decoded picture at `uv`, as gamma-encoded R'G'B': luma and colour
// difference each low-passed along the line by its own bandwidth.
fn composite(uv: vec2<f32>) -> vec3<f32> {
    let step = hires_step();
    var luma = 0.0;
    var luma_w = 0.0;
    var chroma = vec2<f32>(0.0);
    var chroma_w = 0.0;
    for (var i = -TAPS; i <= TAPS; i++) {
        let x = f32(i);
        let yuv = rgb_to_yuv(to_video(sample_display(uv + vec2<f32>(x * step, 0.0)).rgb));
        let wy = exp(-x * x / (2.0 * LUMA_SIGMA * LUMA_SIGMA));
        let wc = exp(-x * x / (2.0 * CHROMA_SIGMA * CHROMA_SIGMA));
        luma += yuv.x * wy;
        luma_w += wy;
        chroma += yuv.yz * wc;
        chroma_w += wc;
    }
    return yuv_to_rgb(vec3<f32>(luma / luma_w, chroma / chroma_w));
}

// The light scattered back out of the glass around `uv`. `px` is the
// fragment's physical pixel, which seeds the per-pixel turn of the spiral
// (interleaved gradient noise); `aspect` keeps the disc round on screen.
fn halation(uv: vec2<f32>, px: vec2<f32>, aspect: f32) -> vec3<f32> {
    let turn = TAU * fract(52.9829189 * fract(dot(px, vec2<f32>(0.06711056, 0.00583715))));
    let radius = HALO_RADIUS * hires_step();
    let scale = vec2<f32>(radius, radius / max(aspect, 1e-6));
    var sum = vec3<f32>(0.0);
    var weight = 0.0;
    for (var i = 0; i < HALO_TAPS; i++) {
        // Even area coverage of the unit disc, then a Gaussian of half
        // the radius across it.
        let r = sqrt((f32(i) + 0.5) / f32(HALO_TAPS));
        let a = f32(i) * GOLDEN_ANGLE + turn;
        let w = exp(-2.0 * r * r);
        sum += sample_display(uv + vec2<f32>(cos(a), sin(a)) * r * scale).rgb * w;
        weight += w;
    }
    return sum / weight;
}

@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
    let strength = clamp(u.params.x, 0.0, 1.0);
    let uv = clamp(in.uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let aspect = u.size.y / max(u.size.x, 1.0);
    // The face outline bows; the picture is sampled straight, as on the
    // CRT preset. Faded in with strength for the strength-0 no-op.
    let wuv = mix(uv, warp(uv, u.params.w, aspect), strength);
    let base = sample_display(uv);

    let video = composite(uv);
    let picture = mix(base.rgb, to_light(video), strength);

    // Scanlines follow the raster. t counts lines down the display, with
    // their centres on whole numbers, and foot is one physical pixel row
    // in lines; a pixel row taller than a line averages a whole one. The
    // lines either side reach into this gap too, and every one carries
    // this fragment's colour.
    let lines = max(u.params.y, 1.0);
    let t = uv.y * lines - 0.5;
    let foot = clamp(lines / max(u.size.y, 1.0), 1e-3, 1.0);
    let sigma = mix(vec3<f32>(BEAM_DIM), vec3<f32>(BEAM_BRIGHT), clamp(video, vec3<f32>(0.0), vec3<f32>(1.0)));
    let beam = beam_profile(t, foot, sigma);

    let px = uv * u.size.xy;
    let col = i32(floor(px.x));
    let phase = col % 3;
    let stagger = select(0, SLOT_ROWS / 2, ((col / 3) & 1) == 1);
    let web = (i32(floor(px.y)) + stagger) % SLOT_ROWS == SLOT_ROWS - 1;
    let mask = vec3<f32>(
        select(MASK_DIM, 1.0, phase == 0),
        select(MASK_DIM, 1.0, phase == 1),
        select(MASK_DIM, 1.0, phase == 2),
    ) * select(1.0, WEB_DIM, web) * MASK_BOOST;

    // Corner falloff, as on the CRT preset.
    let c = uv * 2.0 - vec2<f32>(1.0);
    let vig = max(1.0 - clamp(u.params2.x, 0.0, 1.0) * dot(c, c), 0.0);

    let shaded = picture * mix(vec3<f32>(1.0), beam * mask * vig, strength);
    // Scattered light leaves the glass after the mask, so it is not
    // masked, and it is light the mask did not stop, so it adds.
    let halo = halation(uv, px, aspect) * (HALATION * strength);
    let glow = vec3<f32>(GLASS_GLOW * strength);

    // The hard face edge of crt.wgsl, unchanged: the bezels nest on it.
    let half = vec2<f32>(1.0, aspect);
    let rc = CORNER_RADIUS * strength;
    let q = abs((wuv * 2.0 - vec2<f32>(1.0)) * half) - half + vec2<f32>(rc);
    let dist = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - rc;
    let aa = max(fwidth(dist), 1e-6);
    let face = 1.0 - clamp(dist / aa + 0.5, 0.0, 1.0);
    return vec4<f32>((shaded + halo + glow) * face, 1.0);
}
