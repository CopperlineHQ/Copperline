# zz9k-plugin

Bundled WebAssembly Zorro expansion board implementing the ZZ9000 SDK v2
crypto-accelerator services (`CORE`, `MEMORY`, and `CRYPTO`: SHA-1/2, BLAKE2,
HMAC, Poly1305, ChaCha20-Poly1305, AES-GCM, X25519, P-256, and RSA) using
pure-Rust RustCrypto crates.

This crate is a standalone Cargo workspace with its own `Cargo.lock`; the root
emulator embeds the prebuilt `assets/zz9k/zz9k_plugin.wasm` artifact so
ordinary `cargo build` runs do not require the `wasm32` target.

## Documentation

- Protocol and register specification: [docs/internals/zz9k.md](../../docs/internals/zz9k.md)
- Zorro WASM plugin ABI: [docs/zorro.md](../../docs/zorro.md)

## Building and testing

```sh
# Native unit tests (inside this directory)
cargo test --locked
cargo clippy --locked -- -D warnings

# Rebuild and install assets/zz9k/zz9k_plugin.wasm
rustup target add wasm32-unknown-unknown
make
```
