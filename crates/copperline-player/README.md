# copperline-player

Standalone, launcher-free single-game desktop player built on the Copperline
core. A game manifest (`COPPERLINE_GAME_MANIFEST`, modeled on
[game.example.toml](game.example.toml)) is compiled into the player binary by
`build.rs`, while the game's media payload ships as a sidecar file next to the
executable so the GPL-3.0-or-later player binary stays separate from third-party
game assets.

Debuggers, control servers, synthesizers, and launcher network stacks are
intentionally omitted from this crate's feature set.

## Documentation

- Packaging native desktop and single-file web bundles:
  [docs/guide/publishing.md](../../docs/guide/publishing.md)

## Building

Use the `tools/publish` helper from the repository root, or build directly with
a manifest path:

```sh
COPPERLINE_GAME_MANIFEST=/path/to/game.toml cargo build --release -p copperline-player
```
