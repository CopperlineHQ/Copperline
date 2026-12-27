# Display, shaders, and bezels

Copperline renders the Amiga's full Denise overscan field and then frames,
scales, deinterlaces, and optionally passes it through a CRT shader or monitor
bezel for the desktop window.

## Quick recipes

**Crisp whole-pixel fit with automatic border crop (16:9 / 4K monitors):**

```toml
[display]
overscan = "smart"
autocrop = true
scaling = "integer"
```

**Authentic Commodore 1084 CRT look:**

```toml
[display]
bezel = "1084"
shader = "crt"
phosphor = 0.35
```

**Living-room composite TV look:**

```toml
[display]
bezel = "classic"
shader = "tv"
```

## Full `[display]` reference

```toml
[display]
overscan = "tv"          # "tv" (default), "smart", or "full"
tv_h_centre = 0          # TV picture centring in lo-res pixels, -16..16 (+ = right)
tv_v_centre = 0          # TV picture centring in scan lines, -8..8 (+ = down)
pixel_aspect = "tv"      # "tv" (default, 4:3 CRT) or "square" (exact 2x2 lo-res)
scaling = "smooth"       # "smooth" (default, aspect fit) or "integer" (whole multiples)
autocrop = false         # crop window to the programmed display window
deinterlace = true       # motion-adaptive interlace weaving (default true)
phosphor = 0.0           # CRT persistence fraction, 0.0 (off) to 0.95
shader = "none"          # "none", "scanlines", "mask", "crt", "tv", or a .wgsl path
shader_strength = 1.0    # shader blend factor, 0.0-1.0
bezel = "off"            # monitor front: "off", "1084", or "classic"
# bezel_stickers = "stickers"  # folder of PNG decals on the bezel
perf_overlay = false     # show performance overlay at startup
tint = "none"            # "none", "bw", "green", "amber", or "sepia"
menu_scale = "1x"        # pop-up menu scale: "1x" or "2x"
full_screen = false      # start borderless fullscreen
maximized = false        # start bordered maximized (full_screen takes precedence)
monitor = "auto"         # "auto", "primary", 1-based --list-monitors number, or name
# position = [100, 80]   # top-left logical pixels on selected monitor
window_scale = 1.0       # initial window size multiplier, 0.5-4.0
# title = "{app} {version} · {machine} · {rom}"
status_bar = true        # show status bar at startup
track_display = "track"  # floppy counter: "track" (0-159) or "cylinder" (CYL.SIDE)
vsync = true             # synchronize desktop presentation to vblank
hidpi_texture = true     # draw presentation texture at HiDPI device-pixel density
```

## Framing, overscan, and centring

| `overscan` | What is shown | Best for |
|---|---|---|
| `"tv"` (default) | Standard 4:3 TV aperture (`716×540` glass; PAL and NTSC fill the same shape, border colour reaches every edge) | Everyday games and Workbench |
| `"smart"` | TV aperture with bounded automatic horizontal recentering (up to ±8 lo-res pixels after 25 stable frames) | Off-centre artwork (e.g. CD32 boot logo) and wide-screen autocrop |
| `"full"` | Full captured Denise overscan raster; standard pictures centre unless any band uses horizontal overscan | Inspecting full overscan effects and scrollers |

- **Blank frames** showing only border colour retain the previous frame's
  aperture and centring to prevent sideways jumps between Kickstart screens.
- **`tv_h_centre` / `tv_v_centre`:** Nudge the TV aperture (`-16..16` lo-res
  pixels right, `-8..8` scan lines down)—equivalent to a CRT monitor's
  H-CENTER/V-CENTER knobs (**Video Settings -> Screen Centring**;
  [remembered like any menu setting](ui.md#menu-settings-persist)). Ignored in
  `"full"` mode; included in screenshots and frame dumps.
- **`COPPERLINE_OVERSCAN=full|tv|smart`** overrides `overscan` for one run.

## Pixel aspect, scaling, and autocrop

- **`pixel_aspect`:** `"tv"` (default) reproduces 4:3 CRT non-square pixels
  (PAL lo-res slightly wider than tall); `"square"` maps one host row per woven
  scanline (`320×256` → exact `640×512`) for side-by-side pixel comparison.
  Switch live via **Video Settings -> Pixel Aspect** or override with
  `COPPERLINE_PIXEL_ASPECT=tv|square`.
- **`scaling`:**
  - `"smooth"` (default): fits the unresampled canvas to the window preserving
    aspect ratio in one interpolation pass so 1-line scanline patterns stay even
    whenever the window is at least 1× physical size (`716×537` plus status bar).
  - `"integer"`: draws whole physical-pixel multiples centred in black borders,
    point-sampled. Under `"tv"` aspect, horizontal and vertical axes choose
    independent integer factors within 10% of 4:3 (for example 4:5 for NTSC
    200-line games on 1080p with autocrop); under `"square"`, factors are
    uniform. Falls back to smooth fit only if the window is smaller than 1×.
  - **RTG and 31 kHz programmable modes (`VARBEAMEN`):** Integer scaling scales
    RTG screens from their own native resolution (e.g. `640×480` at 2× on 1080p)
    and scales DblNTSC/DblPAL/Productivity modes in whole pixel blocks per Amiga
    pixel and line. Menus and overlays composite at UI scale without disturbing
    the exact RTG pixel grid.
- **`autocrop`:** Dynamically crops the window to active scanlines with fetched
  bitplane data (expanding immediately, tightening after ~0.5 s of stability).
  Combined with `overscan = "smart"` and `scaling = "integer"`, it selects from
  the unmasked raster so the entire active display fits at the largest whole
  multiplier without clipping artwork. Automatically suspended while a monitor
  bezel or RTG screen is active, or when a menu/panel is open. Window-only:
  scheduled screenshots, frame dumps, and recordings keep the full configured
  aperture.

## Deinterlacing and phosphor persistence

- **`deinterlace`:** `true` (default) uses motion-adaptive weaving to combine
  interlaced (LACE) fields without combing; `false` line-doubles each field
  (classic interlace bob/flicker). Override for one run with
  `COPPERLINE_DEINTERLACE=0`.
- **`phosphor`:** Blends `0.0`–`0.95` of the previous frame to fuse field-rate
  flicker/dither (values around `0.3`–`0.5` work well, at the cost of slight
  motion trails). Default `0.0` keeps screenshots and frame dumps frame-exact.
  Override with `COPPERLINE_PHOSPHOR=0.4`.

## CRT shaders and screen tints

`shader` runs a GPU post-processing pass over the desktop window:

| `shader` | Visual effect |
|---|---|
| `"none"` (or `"off"`) | Untouched picture; zero GPU pass cost (default) |
| `"scanlines"` | Raised-cosine 15 kHz scanline gaps at the emulated field-line pitch, brightness-compensated |
| `"mask"` | Staggered RGB phosphor shadow-mask triads keyed to physical window pixels |
| `"crt"` | Modelled on the Commodore 1084's Philips M34EAQ10X tube: rectilinear raster inside a bowed glass outline with 11.6 mm corner arcs, scanlines, aperture grille, vignette, and subtle room-light glass glow |
| `"tv"` | Living-room RF/composite TV: reduced chroma bandwidth, subtle colour bleed, brightness-dependent scanline bloom, slot mask, and glass halation |
| `path/to/file.wgsl` | Custom fragment shader (see [Custom WGSL shaders](#custom-wgsl-shaders)) |

- **`shader_strength`:** `0.0`–`1.0` (default `1.0`). Change preset and
  strength live under **Video Settings -> CRT Shader** / **Shader Strength**,
  or override via `COPPERLINE_SHADER` and `COPPERLINE_SHADER_STRENGTH`.
- **`tint`:** `"none"` (default), `"bw"`, `"green"`, `"amber"`, or `"sepia"`
  (matching the browser frontend's **Screen** tints; override via
  `COPPERLINE_TINT`). Composes with `shader` (e.g. `tint = "green"` + `shader =
  "crt"`).
- **Where effects apply:** Interactive screenshots (`Cmd+S` / `Alt+S`) include
  shaders, bezels, stickers, and tints; scheduled headless captures
  (`--screenshot-after`), `--dump-frames`, video recordings, and control-protocol
  captures read the clean presentation buffer. Shaders also pause automatically
  while a menu/panel is open, on RTG scanout, and on 31 kHz programmable modes.

## Monitor bezels and stickers

`bezel` frames the display in a resolution-independent monitor cabinet:

- `"off"` (default): no frame.
- `"1084"`: Commodore 1084-inspired pale cabinet with recessed moulding, model
  badge, Copperline badge, and red power LED.
- `"classic"`: simpler rounded monitor frame.
- Legacy booleans `true`/`false` still map to `"1084"`/`"off"`.

With a bezel active, the tube shows the full overscanned raster edge-to-edge so
the rounded glass corners clip into border colour rather than active playfield.
Toggle live with `Cmd+M` / `Alt+M` or
**Video Settings -> Monitor Bezel**, or override with `COPPERLINE_BEZEL`.
Bezels stay active on 31 kHz programmable modes and pause during open menus or
RTG scanout.

### Bezel stickers (`bezel_stickers`)

Point `bezel_stickers` (or `COPPERLINE_BEZEL_STICKERS`) at a folder of up to 16
`*.png` images to place die-cut decals along the cabinet's top band. Add an
optional `stickers.toml` in that folder for exact placement:

```toml
[[sticker]]
image = "retro32.png"   # filename inside the folder
x = 0.32                # centre X (fraction of bezel width)
y = 0.935               # centre Y (fraction of bezel height from top)
width = 0.11            # width as fraction of bezel width (height follows aspect)
rotate = -2.5           # degrees clockwise
opacity = 1.0

[[sticker]]
image = "badge.png"     # omit x/y for the next automatic top-band slot
```

The same schema (as JSON) drives the browser frontend's `#bezel-stickers` hook
(see [Browser frontend](browser.md)).

## Window placement, title, HUD, and presentation

- **`title`:** Custom window title template using `{app}`, `{version}`,
  `{machine}` (`{m}`), `{rom}` (`{r}`), and `{hash}` (8-digit ROM hash); use
  `{{`/`}}` for literal braces. Example: `title = "Workbench · {m} · {r}"`.
- **`window_scale` (`0.5`–`4.0`), `full_screen`, `maximized`, `monitor`, `position`:**
  Control initial window geometry and host display. `full_screen` beats
  `maximized`; `--windowed` clears both. `monitor` accepts `"auto"`,
  `"primary"`, a 1-based `--list-monitors` number, or an exact name (prefix
  `"name:"` if a monitor is literally named `primary` or `2`). On Wayland, the
  compositor owns normal window placement; only fullscreen can target a display.

  ```sh
  copperline --list-monitors
  copperline --monitor 2 --full-screen
  copperline --monitor 2 --window-position 100 80
  copperline --run build/hello --window-scale 2
  ```

- **`status_bar`, `track_display`, `menu_scale`, `perf_overlay`:** Toggle the
  status bar (`Cmd+Shift+F` /
  `Alt+Shift+F`), choose track (`0–159`) vs
  cylinder (`40.1`) floppy readout, pick `"1x"`/`"2x"` menu size, or show the
  [performance overlay](ui.md#performance-overlay)
  (`Cmd+P` / `Alt+P`;
  `--perf-overlay`).
- **`vsync`:** Strict FIFO vblank sync (`true`, default) prevents tearing;
  `false` may lower latency at the risk of tearing. Note that 50 Hz PAL on a
  fixed 60/120 Hz screen can still show cadence judder with VSync on.
- **`hidpi_texture`:** `true` (default) renders at full HiDPI pixel density;
  `false` uploads a 1× canvas texture and lets the GPU upscale (~1/4 upload
  cost on slower GPUs, identical under integer scaling).
- **Threaded rendering/presentation:** Rendering and GPU presentation run on
  worker threads by default; `COPPERLINE_THREADED_RENDER=0` and
  `COPPERLINE_THREADED_PRESENT=0` revert to synchronous main-thread paths for
  diagnostics.

(custom-wgsl-shaders)=
## Custom WGSL shaders

Setting `shader = "path/to/my_shader.wgsl"` loads a custom WGSL fragment shader
into the CRT pass. The fastest starting point is copying one of the built-in
presets (`src/video/window/shaders/scanlines.wgsl`, `mask.wgsl`, `crt.wgsl`, or
`tv.wgsl`) and editing `fs_main`.

Every custom shader must declare these exact bindings and both entry points:

```wgsl
struct CrtUniforms {
    // Display sub-rect of src_tex in UV space: xy origin, zw size.
    src_rect: vec4<f32>,
    // xy: viewport size in physical pixels. zw: source display texels.
    size: vec4<f32>,
    // x: strength (0 = no-op, 1 = full). y: scanline count across display height.
    // zw: preset-internal (zero for custom shaders).
    params: vec4<f32>,
    // y: hi-res pixels across display rect. x, zw: reserved (zero for custom shaders).
    params2: vec4<f32>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_samp: sampler;
@group(0) @binding(2) var<uniform> u: CrtUniforms;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VOut {
    let tc = vec2<f32>(f32((idx << 1u) & 2u), f32(idx & 2u));
    var out: VOut;
    out.uv = tc;
    out.pos = vec4<f32>(tc * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    return out;
}

// Clamp half a texel inside src_rect so linear taps never sample the status bar.
fn sample_display(uv: vec2<f32>) -> vec4<f32> {
    let half_texel = 0.5 * u.src_rect.zw / max(u.size.zw, vec2<f32>(1.0));
    let lo = u.src_rect.xy + half_texel;
    let hi = u.src_rect.xy + u.src_rect.zw - half_texel;
    let tc = clamp(u.src_rect.xy + uv * u.src_rect.zw, lo, hi);
    return textureSample(src_tex, src_samp, tc);
}

@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
    let uv = clamp(in.uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let base = sample_display(uv);
    let strength = clamp(u.params.x, 0.0, 1.0);

    // Example: green monochrome monitor with scanlines at emulated line pitch.
    let lines = max(u.params.y, 1.0);
    let profile = 0.5 - 0.5 * cos(6.283185307 * uv.y * lines);
    let luma = dot(base.rgb, vec3<f32>(0.299, 0.587, 0.114));
    let tube = vec3<f32>(0.2, 1.0, 0.35) * luma * (0.6 + 0.4 * profile);

    return vec4<f32>(mix(base.rgb, tube, strength), 1.0);
}
```

- All three bindings are fragment-visible only (`vs_main` cannot read them).
- Always sample through `src_rect` with a half-texel inset so magnified frames
  do not bleed the status-bar hairline into the bottom row.
- Rely only on `src_rect`, `size`, `params.x` (strength), `params.y` (scanlines),
  and `params2.y` (hi-res width). If you fork `crt.wgsl` or `tv.wgsl`, hardcode
  curvature/vignette constants because `params.zw` and `params2.xzw` are zero
  for custom shaders.
- **Live reload:** Leave Copperline running, edit the `.wgsl` file, and pick
  **Video Settings -> CRT Shader -> Custom** again. Copperline validates WGSL
  syntax and entry points up front (refusing files over 1 MiB); errors log
  line/column diagnostics, show an on-screen notice, and fall back to `"none"`
  without stopping the machine.
