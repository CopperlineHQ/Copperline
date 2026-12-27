# flyerclip

Pure-Rust implementation of the NewTek Video Toaster Flyer clip container,
VTASC video codec, and audio formats, powering Copperline's emulated Video
Flyer playback as well as the `flyerclip` CLI and `flyer-convert` GUI tools.

## Documentation

- Container and VTASC codec specification: [FORMAT.md](FORMAT.md)
- Video Toaster 4000 and Video Flyer usage in Copperline:
  [docs/guide/configuration.md](../../docs/guide/configuration.md) (Video slot)

## Building and testing

`flyerclip` is a member of the root Cargo workspace:

```sh
cargo test -p flyerclip
cargo build --release --bin flyerclip --bin flyer-convert
```
