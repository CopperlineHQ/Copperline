# Contributing

Copperline models Amiga hardware behaviour. Contributions should describe
the underlying 68000, Agnus, Denise, Paula, CIA, floppy, expansion, or timing
behaviour they change.

Do not add compatibility branches keyed to a game, demo, ROM, disk, config, or
filename. If a workaround is unavoidable, isolate it behind a hardware-derived
condition and add a TODO for the more accurate model that should replace it.

Copperline is licensed under the GNU General Public License v3.0 or later
([LICENSE](LICENSE)). By contributing, you agree that your contributions are
licensed under the same terms.

## Getting oriented

- Build prerequisites and Cargo features: [Getting Started](docs/guide/getting-started.md)
- Source tree layout, frame loop, and host boundary: [Architecture](docs/internals/architecture.md)
- Chipset and CPU timing models: [Timing](docs/internals/timing.md) and [CPU](docs/internals/cpu.md)

## Which branch

Open every pull request against `main`, the default branch: fixes,
features and documentation alike. Releases are tagged from `main` too
([RELEASE.md](RELEASE.md#branches)). Say in the pull request when a change could
break existing configurations, save states or scripts (removed or renamed
options, changed defaults, format or protocol changes), and record it in
[CHANGELOG.md](CHANGELOG.md).

## Assets

Do not commit or attach copyrighted ROMs, disks, hard-disk images, CD images,
or other third-party assets. Local test assets belong in `test-assets/` or in
the repository root, where `.gitignore` excludes the known ROM and disk
extensions.

Bug reports may name the software used to reproduce a problem, but should not
upload the image itself. Prefer a small hardware-focused reproduction when one
can be made.

## Checks

Run the asset-free checks before opening a pull request:

```sh
cargo fmt --all --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --locked
cargo test --profile ci --locked   # optimized suite: probe goldens and save-state checks
```

Standalone workspaces under `crates/` (`crates/cputest-runner`,
`crates/hostsocket-plugin`, `crates/zz9k-plugin`) and `tools/bezel-preview`
maintain their own `Cargo.lock` files; when you change one, run `cargo test
--locked` and `cargo clippy --locked -- -D warnings` inside its directory as
well.

Documentation changes should also build cleanly:

```sh
cd docs
python3 ../tools/prepare-docs.py
myst build --html --ci --strict
python3 ../tools/build-docs-pdf.py --ci --strict
test -s _build/exports/copperline.pdf
myst build --html --ci --strict --check-links
```

These are the checks CI runs; the last one, external link checking, is
advisory there and reports unresolved links as warnings.
[docs/README.md](docs/README.md) explains the version-identity step, the PDF
helper and the link check.

The ignored integration tests under `tests/` require local ROM and disk
assets. Select the ones whose assets you have installed rather than running
every ignored test: an `image_regression` test fails when its assets are
absent, while some older asset-backed suites still pass without running, so
a pass is not evidence that the scenario was exercised. See
[tests/README.md](tests/README.md) for the expected filenames and lookup order.
