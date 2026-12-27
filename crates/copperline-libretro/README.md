# copperline-libretro

Libretro core frontend for the Copperline Amiga emulator, supporting RetroArch
and other libretro frontends across A500, A1200, and CD32 profiles, WHDLoad
packages, disk playlists, save states, cheats, and rollback netplay.

## Documentation

- User setup, Kickstart filenames, core options, controls, and netplay:
  [docs/guide/libretro.md](../../docs/guide/libretro.md)

## Building and testing

`copperline-libretro` is a member of the root Cargo workspace:

```sh
cargo build --release -p copperline-libretro
cargo test -p copperline-libretro
```

The built shared library lands in `target/release/` (`libcopperline_libretro.so`,
`libcopperline_libretro.dylib`, or `copperline_libretro.dll`); the core info
file `copperline_libretro.info` lives in `crates/copperline-libretro/`.
