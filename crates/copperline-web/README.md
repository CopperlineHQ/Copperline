# copperline-web

WebAssembly (`wasm32-unknown-unknown`) frontend for the Copperline Amiga
emulator, powering the online demo at [copperline.dev/try](https://copperline.dev/try/)
and embeddable browser sessions (`WebEmu`, `RtcLink`, and single-HTML publisher
kits).

## Documentation

- Playing in the browser, building the WASM bundle, and embedding `WebEmu`:
  [docs/guide/browser.md](../../docs/guide/browser.md)
- Single-file web publishing (`tools/publish-web`):
  [docs/guide/publishing.md](../../docs/guide/publishing.md)

## Building

Requires the `wasm32-unknown-unknown` target and the exact `wasm-bindgen-cli`
version pinned in [Cargo.toml](Cargo.toml):

```sh
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown -p copperline-web
wasm-bindgen --target web --out-dir crates/copperline-web/pkg \
  target/wasm32-unknown-unknown/release/copperline_web.wasm
```

Serve `crates/copperline-web/www` with any static HTTP server (or run
`tools/publish-web` to pack a standalone single-file HTML bundle).
