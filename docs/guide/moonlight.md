# Streaming to Moonlight

The experimental Linux recipe in `packaging/wolf/` runs one interactive
Copperline session on a server without a monitor or desktop. A
[Moonlight](https://moonlight-stream.org/) client plays the picture and
stereo sound and sends back keyboard, mouse and controller input.

This setup uses [Wolf](https://games-on-whales.github.io/wolf/stable/)
as the streaming host. You do not need Sunshine as well. Wolf creates
a virtual Wayland display, provides a PulseAudio sink for the session
and handles encoding and input. Copperline opens its normal fullscreen
window on that display and runs in real time. Leave off `--terminal`,
`--noaudio` and [headless capture flags](headless.md).

```text
  Linux server (no desktop)                         Client device
  +----------------------------------------+        +-------------------+
  | Wolf (virtual Wayland + PulseAudio)    |  LAN   | Moonlight client  |
  |   └── Copperline container (fullscreen)| =====> | video, audio,     |
  |       └── /media/amiga (host mount)    | <===== | kbd/mouse/gamepad |
  +----------------------------------------+        +-------------------+
```

## Build the app image

Use an x86-64 Linux host with Docker Engine and a Vulkan-capable GPU.
Follow the [Wolf quickstart](https://games-on-whales.github.io/wolf/stable/user/quickstart.html)
for your GPU, pair Moonlight and try Wolf's **Test ball** first. For
Proxmox, check the LXC and virtual device sections of that guide. The
Docker daemon running the apps must be able to see the GPU and any
media directories you plan to mount. Gamepads need Wolf's virtual input
device setup on the host. In a restricted container, try keyboard and
mouse first.

From the Copperline source root, with the
[Linux build dependencies](getting-started.md#system-requirements) installed,
build the native binary and the image on the machine running Wolf's Docker
daemon. Use the default Cargo target directory. The image includes the same
bundled ROMs as the release packages. `tools/fetch-whdload.sh` downloads the
[WHDLoad support archives](whdload.md#whdload-support-archives) and is only
needed if you plan to run WHDLoad games. Keep your own media outside the
build context.

```sh
tools/fetch-whdload.sh
cargo build --release --locked --bin copperline
docker build -f packaging/wolf/Dockerfile -t localhost/copperline-wolf:local .
```

## Add Copperline to Moonlight

1. Stop Wolf and back up its generated `/etc/wolf/cfg/config.toml`.
   Use the host path backing `/etc/wolf` if you customised the mount.
2. In the version 2 [Wolf configuration](https://games-on-whales.github.io/wolf/stable/user/configuration.html),
   find the `[[profiles]]` block with `id = "moonlight-profile-id"`.
   Insert the contents of `packaging/wolf/app.toml` after its existing apps,
   **before the next profile**. Leave the pairing and encoder settings intact.
3. Start Wolf and refresh the app list in Moonlight. Select **Copperline**.
   The first boot shows the AROS insert-disk screen. **Alt+Q** quits
   Copperline (see [Keyboard shortcuts](ui.md#keyboard-shortcuts) for all
   in-session keys). End the session before editing its files or rebuilding.

Wolf mounts a persistent home at `/home/retro`. The first launch copies the
example `copperline.toml` there. On the host, edit
`/etc/wolf/<app_state_folder>/Copperline/copperline.toml`. Wolf gives each
paired client its own folder, a long number by default. Look for
`app_state_folder` in the client's `[[paired_clients]]` entry in
`config.toml`. The `profile_data` path in Wolf's documentation is for apps
started from inside Wolf UI, not directly from Moonlight.

Subsequent launches keep your edits. Save states and other
[host files](ui.md#where-files-go) live under `Documents/Copperline` in
the same home. Each paired client starts with its own copy of the example
config and does not see another client's files.

## Boot a disk

Give the session user read access to a dedicated media directory. For
example, with the disk at `/srv/amiga/game.adf` on the Docker host,
replace the app runner's `mounts = []` in Wolf's config and restart Wolf.

```toml
mounts = ["/srv/amiga:/media/amiga:ro"]
```

In the persistent **Copperline** config, enable the following section.
Use the path as seen inside the app container.

```toml
[floppy.df0]
path = "/media/amiga/game.adf"
write_protected = true
```

If the software requires Kickstart, put your own ROM in the same directory
and set `rom = "/media/amiga/KICK13.ROM"` at the **top** of the file,
before any table headers. See [configuration](configuration.md) for other
machines and media. The disk is read-only. Use save states in the
session home to keep progress after the app container exits.

## Check timing and controls

For PAL, select 50 fps in Moonlight if available and use a client display
at 50 or 100 Hz. If the emulator keeps up but the bar in the test below
skips positions, try a 100 fps session on a client that supports it.
A faster virtual display can give Wayland more opportunities to present
each field. It also costs more to encode and stream. For NTSC, set
`video = "NTSC"` under `[chipset]` and try 60 fps. The emulated field
rate, capture rate and physical refresh are separate clocks. A 60 Hz
screen can repeat frames during PAL scrolling.

The optional PAL A500 test in `packaging/wolf/stream-test.s` needs the
Motorola syntax version of vasm and the
[Copperline command-line tools](getting-started.md#command-line-tools).
Build it from the source root.

```sh
cargo build --release --locked --bin copperline-ctl
vasmm68k_mot -m68000 -Fhunkexe -o target/stream-test packaging/wolf/stream-test.s
target/release/copperline-ctl exe2adf target/stream-test --boot
```

Copy `target/stream-test.adf` to the media directory and use it in DF0
with the default A500 and AROS. The program takes over the machine until
reset. Use **Alt+Q** to exit.

| Check | Expected result |
| --- | --- |
| Motion | A white bar moves down four scanlines per field and starts again every 50 fields. |
| Stereo and sync | The background flashes for five fields at each restart. A tone starts with the flash, alternating left (440 Hz) and right (660 Hz). |
| Mouse | Holding the left button turns the background orange. Releasing restores it. |
| Gamepad | Holding fire on port 2 turns the background green. Try reconnecting the pad during play. |
| Keyboard | Press **Alt+J** to switch to keyboard joystick mode. Holding **Right Ctrl** should now turn the background green. |

To measure input delay, film the button and display together and count
frames from the press to the colour change. For audio delay, compare the
flash and tone in a recording of the client with sound. Repeat after
several minutes to distinguish a constant offset from drift.

The example sets [audio output lead](configuration.md#audio-live-lead)
to 50 ms, the minimum. This is only Copperline's queue. If audio breaks
up, try 100 or 150 ms and recheck sync. Leave the audio device on default
so the image's ALSA PulseAudio plugin follows Wolf's session sink.

If playback stutters, add `"RUST_LOG=info"`, `"COPPERLINE_PRESENT_PROFILE=1"`
and `"COPPERLINE_REAL_PACING_PROFILE=1"` to the runner's existing `env`
array temporarily. Restart Wolf and inspect the running app with
`docker logs` using its container ID from `docker ps`. Check for a
hardware Vulkan adapter, regular frame submissions and rising audio
underrun counts. Compare those readings with Moonlight's streaming
statistics. When reporting a problem, include the GPU and encoder,
Wolf version, client and refresh rate, audio lead and observed delays.
