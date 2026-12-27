# hostsocket-plugin

Bundled WebAssembly Zorro expansion board implementing `bsdsocket.library`
networking over an embedded `smoltcp` TCP/IP stack (TCP, UDP, DNS, and raw
ICMP). Works with its companion guest stub ROM built from
[guest/hostsocket/](../../guest/hostsocket/).

This crate is a standalone Cargo workspace with its own `Cargo.lock`; the root
emulator embeds the prebuilt `assets/hostsocket/hostsocket_plugin.wasm`
artifact so ordinary `cargo build` runs do not require the `wasm32` target.

## Documentation

- HostSocket configuration and usage:
  [docs/guide/configuration.md](../../docs/guide/configuration.md)
- `bsdsocktest` suite status: [docs/bsdsocktest-status.md](docs/bsdsocktest-status.md)
- Zorro WASM plugin ABI: [docs/zorro.md](../../docs/zorro.md)

## Building and testing

```sh
# Native unit tests (inside this directory)
cargo test --locked
cargo clippy --locked -- -D warnings

# Rebuild and install assets/hostsocket/hostsocket_plugin.wasm
rustup target add wasm32-unknown-unknown
make
```
