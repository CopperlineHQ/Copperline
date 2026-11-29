# Release Checklist

Copperline is currently released as a source application rather than a
crates.io library, so the root package remains marked `publish = false`.

## Branches

Copperline has two long-lived branches:

- `main` is the default branch and the development line. New features, and
  anything that breaks compatibility, land here for the next major release.
  Nothing is released from `main`: when that release is ready for its first
  beta, cut `v2` from `main` and tag the beta there.
- `v1` is the 1.x maintenance branch, cut from `main` after 1.0.0. Fixes land
  here, and 1.x releases are tagged from it.

Fixes reach `main` by merging `v1` forward, not by cherry-picking:

```sh
git checkout main
git merge --no-ff v1
```

Merge forward after each fix lands on `v1` and after every release from it,
so `git log main..v1` stays empty between merges and no fix is left behind.
The exception is a fix that was made on `main` first and also affects 1.x:
cherry-pick it onto a branch from `v1` with `git cherry-pick -x`, so the
commit records where it came from, and open the pull request against `v1`.

What may land on `v1`: bug fixes, documentation corrections, packaging fixes,
dependency patch and security updates, and small additions that change no
existing behaviour. What may not: anything that stops existing
configurations, save states or scripts working the same way. That rules out
removed or renamed configuration keys and command-line flags, changed
defaults, save-state chunk version bumps (an additive `#[serde(default)]`
field is fine), netplay wire protocol changes, MSRV bumps and new major or
minor series of dependencies. Dependabot opens grouped patch updates against
`v1`; it raises security updates against `main` only, so port those by hand
(`cargo deny` in CI on `v1` flags the advisory).

Resolving a forward merge:

- `Cargo.toml` and the lockfiles: a release bump on `v1` edits the version
  line that `main` also owns. Keep `main`'s version.
- `crates/copperline-web/Cargo.lock`, `crates/copperline-player/Cargo.lock`
  and `crates/copperline-libretro/Cargo.lock`: `main` deleted them when the
  frontends joined the root workspace, which locks them in the root
  `Cargo.lock`. A `v1` change to one shows as a modify/delete conflict; keep
  the deletion.
- `packaging/linux/dev.copperline.Copperline.metainfo.xml`: keep both
  sides, so `main` lists every release.
- `Formula/copperline.rb`: take `v1`'s while `v1` is the newest stable line.
  The tap serves the formula from the default branch, so the forward merge is
  what moves `brew upgrade` users to a 1.x release. `brew install --HEAD`
  builds `main`.
- Golden renders (`timing-test/golden/`, `tests/golden/`): when both sides
  changed one, re-bless on the merge result rather than picking a side (see
  `timing-test/README.md`).

To release from `v1`, follow the rest of this checklist on `v1`: bump the
version, run the checks, push the branch, tag, then commit the Homebrew
update there and merge forward. Push the release commit to `v1` before the
tag: the `Browser demo` and `Docs site HTML` workflows publish to
copperline.dev only when the tagged commit is already on a `vN` release
branch, and skip any other `v*` tag with a notice (the release-asset
workflows still run for it). Once two release branches are live, such as
`v1` alongside a `v2` beta, the site shows whichever of their tags was pushed
last; to switch it back, run those two workflows by hand (Actions tab, "Use
workflow from") on the tag the site should show.

The push-triggered workflows run on both branches, and pull requests are
checked whichever branch they target. Those workflows save Rust build caches
only on `main`; on `v1` they restore the default branch's. The CPU
conformance workflow follows the same cache policy for PR and scheduled runs.

## Changelog and manual compatibility

Update `CHANGELOG.md` in the same change as user-visible behaviour. Record
configuration/CLI renames with the status of old spellings (alias, ignored or
rejected), changed defaults, and save-state container/chunk changes with the
versions that can read them. Keep unreleased entries separate from tagged
releases. Before tagging, move the release entries out of **Unreleased** and
add the version and date. Older compatibility milestones are deliberately
selective, not a reconstruction of every historical release.

Review `docs/guide/troubleshooting.md` when a compatibility rule or hardware
limit changes. The HTML banner and sidebar footer, and the PDF opening page,
are generated from the checked-out package version and source revision; run
`python3 tools/prepare-docs.py` before building HTML (the PDF helper does this
automatically). After a forward merge, regenerate from the destination branch
rather than keeping the maintenance branch's generated version text.

The published `/docs` site describes the last published build, which may be a
different series from an installed executable. Keep the version identity in
the publication build, and attach the version-named PDF to every release so
readers of an older version have a matching manual.

## Before Creating the Public Repository

1. Create the public repository from a clean tree with rewritten history.
2. Confirm the tracked tree has no copyrighted ROM, disk, hard-disk, or CD
   images:

   ```sh
   git status --short
   git ls-files | rg -n '\.(rom|ROM|adf|ADF|adz|ADZ|dms|DMS|hdf|HDF|scp|SCP|cue|CUE|bin|BIN|iso|ISO|u12|U12|u13|U13|wasm|WASM|png|jpg|jpeg|gif|pdf|zip|7z|lha|lzx)$'
   ```

   Expected tracked binary files are:

   - `assets/brand/*.png`
   - `assets/aros/aros-amiga-m68k-rom.bin` and
     `assets/aros/aros-amiga-m68k-ext.bin`, the bundled AROS boot ROMs
     (APL-licensed; see `assets/aros/README.md`)
   - `assets/fmv/copperline-fmv.rom`, the GPLv3+ open CD32 Full Motion Video
     cartridge ROM built reproducibly from `fmv-rom/` (see
     `assets/fmv/README.md`)
   - `assets/services/services_rom.bin`, the guest-side host-filesystem
     handler built from `guest/services/`
   - `assets/copperhf/copperhf_rom.bin`, the built-in `copperhf.device`
     autoboot ROM built from `guest/copperhf/`
   - `assets/hrtmon/hrtmon.rom`, HRTMon 2.39 assembled reproducibly from
     the upstream source by `hrtmon-rom/build.sh` (GPL-2.0-or-later; see
     `assets/hrtmon/README.md` and `LICENSE`)
   - `assets/a2091/copperline-a2091.rom`, the bundled open A2091 autoboot ROM
     built from `a2091-rom/` (see `assets/a2091/README.md` and
     `assets/a2091/THIRD_PARTY_NOTICES.txt`)
   - `assets/a4091/a4091_cdfs.rom`, the upstream A4091 v42.39 autoboot ROM
     (mixed redistribution notices and an exact component inventory are in
     `assets/a4091/THIRD_PARTY_NOTICES.txt`)
   - `assets/lide/lide.rom`, `assets/lide/lide-atbus.rom`, and
     `assets/lide/cdfs.rom`, the bundled `lide.device` and ODFileSystem ROMs
     (see `assets/lide/README.md` and `assets/lide/THIRD_PARTY_NOTICES.txt`)
   - `assets/hostsocket/hostsocket_rom.bin` and
     `assets/hostsocket/hostsocket_plugin.wasm`, the bundled HostSocket board
     artifacts built from `guest/hostsocket/` and `crates/hostsocket-plugin/`
   - `assets/zz9k/zz9k_plugin.wasm`, the bundled `zz9k` crypto accelerator
     WASM plugin built from `crates/zz9k-plugin/`
   - `assets/toaster/monitor-preview.png` and
     `assets/toaster/monitor-program.png`, the default Video Toaster monitor
     artwork
   - `docs/images/*.png` and `docs/images/vscode/*.png`; review provenance
     before release when these change
   - `fuzz/corpus/archives/*`, `tests/fuzz-regressions/archives/*`,
     `tests/assets/whdload/TestGame.lha`, `tests/fixtures/*`, and
     `tests/golden/copperhf/*.png` (asset-free test fixtures and goldens)
   - `timing-test/*.bin` probe programs (each built from its adjacent `.asm`)
     and `timing-test/golden/*.png`, the blessed golden renders for
     `tests/probe_golden.rs`
3. Confirm local assets are still ignored:

   ```sh
   git check-ignore -v KICK13.ROM AmigaTestKit.adf cdtv_single.bin
   ```

## Version bump

The root `Cargo.lock` covers the whole root workspace: the emulator and the
browser, player, and libretro frontends that build on it by path. Any
unlocked Cargo command at the root rewrites its `copperline` version line
after a bump. `crates/cputest-runner`, `crates/hostsocket-plugin`,
`crates/zz9k-plugin`, and `tools/bezel-preview` are
standalone workspaces with their own committed `Cargo.lock` files, so a root
build never refreshes them: the cputest runner independently pins the
published `m68k` dependency, and the plugin workspaces pin the dependency
graphs used to build the committed WASM plugins (`assets/hostsocket/hostsocket_plugin.wasm`
and `assets/zz9k/zz9k_plugin.wasm`).
If a manifest changes without regenerating its matching lock, every
`cargo build --locked` in that crate fails at the release tag, and tags are
immutable so the breakage cannot be fixed after the fact (issue #219: the
`v0.12.0` tag shipped the then-separate `crates/copperline-web/Cargo.lock`
still pinning `copperline 0.11.0`).

In the same commit as any version bump, resync the affected locks and commit
them:

```sh
cargo tree --workspace > /dev/null                       # root version bump
(cd crates/cputest-runner && cargo update -p m68k)       # m68k requirement change
(cd crates/hostsocket-plugin && cargo update)            # its manifest/dependencies change
(cd crates/zz9k-plugin && cargo update)                  # its manifest/dependencies change
(cd tools/bezel-preview && cargo update)                 # its manifest/dependencies change
```

The `Lockfile sync` workflow (`.github/workflows/locks.yml`) runs these
checks on every pull request, push to `main` or `v1`, and `v*` tag push, so a tag
cut from a commit with a stale lock turns red within about a minute --
delete and re-cut the tag if that happens. The pre-tag check below is still
part of the checklist so the drift never reaches the tag at all; the
v0.12.0 breakage happened precisely because the tag was cut from a fresh
bump commit before any CI had run against it.

## Checks

Run these before tagging a source release:

```sh
cargo fmt --all --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --locked
```

Confirm every lockfile is in sync (fails if a version bump missed one; see
"Version bump" above):

```sh
cargo tree --workspace --locked > /dev/null
(cd crates/cputest-runner && cargo tree --locked > /dev/null)
(cd crates/hostsocket-plugin && cargo tree --locked > /dev/null)
(cd crates/zz9k-plugin && cargo tree --locked > /dev/null)
(cd tools/bezel-preview && cargo tree --locked > /dev/null)
```

Build the documentation:

```sh
cd docs
python3 ../tools/prepare-docs.py
myst build --html --ci --strict
python3 ../tools/build-docs-pdf.py --ci --strict
test -s _build/exports/copperline.pdf
myst build --html --ci --strict --check-links
```

CI treats the last command (external link checking) as advisory, so a
release is the point to look at its warnings: re-run it, and fix any link
that still fails rather than one that only timed out once.

On a `v*` tag the `Docs release PDF` workflow rebuilds the PDF and attaches
`Copperline-X.Y.Z-manual.pdf` to the GitHub Release automatically (the
everyday PDF build check stays in the `docs` job in ci.yml). To back-fill a
release whose tag predates the workflow, run it from the Actions tab against
the branch the release was tagged from, with `release_tag` set to that tag.

## Homebrew formula

This repository is its own Homebrew tap (`Formula/copperline.rb`). After
tagging a release, update the formula so `brew install copperline` picks up
the new version:

```sh
VER=X.Y.Z
curl -fsSL "https://github.com/CopperlineHQ/Copperline/archive/refs/tags/v$VER.tar.gz" | shasum -a 256
```

Set `url` to the `v$VER.tar.gz` tarball and `sha256` to the printed digest.
Check the edited formula before committing:

```sh
ruby -c Formula/copperline.rb
brew style ./Formula/copperline.rb
```

After pushing the formula update, refresh the tap and smoke-test the named
formula. Recent Homebrew releases reject path-based formula audit/install
commands unless the formula is loaded from a tap, and Homebrew 7 also
refuses a tap until `brew trust copperlinehq/copperline` has trusted it.
A machine that already trusts the tap does not show that refusal, so the
`Homebrew formula` workflow, which taps afresh, is what checks a new user's
install path.

```sh
brew update
brew audit --strict --formula copperlinehq/copperline/copperline
brew upgrade --build-from-source copperlinehq/copperline/copperline
brew test copperlinehq/copperline/copperline
```

## Linux: AppImage

Linux releases ship as an **AppImage** (`packaging/appimage/`). Add a
`<release>` entry to `packaging/linux/dev.copperline.Copperline.metainfo.xml`
when bumping the version. The `AppImage` workflow builds it on `ubuntu-22.04`
and, on a `v*` tag, attaches
`Copperline-X.Y.Z-<arch>.AppImage` to the GitHub Release automatically. To
build one by hand on a Linux host:

```sh
./packaging/appimage/build-appimage.sh
```

The AppImage's binaries are built with profile-guided optimisation; see
[Profile-guided optimisation](#profile-guided-optimisation) below. A hand
build needs rustc's `llvm-tools` component for it, or
`COPPERLINE_PGO=0 ./packaging/appimage/build-appimage.sh` for a plain
release build.

## Windows

Windows distribution includes an installer and a portable ZIP per
architecture (`packaging/windows/`). The `Windows` workflow builds them
natively on `windows-latest` (x86-64) and `windows-11-arm` (ARM64) and, on a `v*` tag,
attaches `Copperline-X.Y.Z-win-x64-setup.exe`,
`Copperline-X.Y.Z-win-arm64-setup.exe`, `Copperline-X.Y.Z-win-x64.zip` and
`Copperline-X.Y.Z-win-arm64.zip` to the GitHub Release automatically. The
same workflow runs the full release build on pull requests that touch the
code, so it doubles as the Windows build check for both architectures (the
main CI runs on macOS and Linux).

The zips are self-contained: the MSVC C runtime is linked statically (see
`.cargo/config.toml`) so they need no Visual C++ Redistributable, and the
bundled AROS ROM sits in a sibling `aros\` folder that `romsearch.rs` probes
first; the other bundled ROM assets (`fmv\`, `a4091\`, `a2091\`, `lide\`,
`hrtmon\`) are staged beside it the same way. Each shipped `.exe` carries
Windows version details (product name, publisher, file description and
version, shown in Explorer's **Properties -> Details**) that `build.rs`
generates from the Cargo version, so a version bump needs nothing extra
here; a new shipped executable needs an entry in `build.rs`'s
`WINDOWS_EXECUTABLES`, which the zip smoke checks. To build one by hand on a
Windows host (add
`-Target aarch64-pc-windows-msvc` for the ARM64 zip):

```pwsh
packaging/windows/build-zip.ps1
```

A release's packages are built with `-Pgo` as well, which makes the build
profile-guided (see
[Profile-guided optimisation](#profile-guided-optimisation)). It needs Git
for Windows, a checkout with LF line endings (`core.autocrlf false`) and
rustc's `llvm-tools` component.

The installer wraps that exact ZIP payload using Inno Setup 6.3 or newer
(preinstalled on both GitHub runner images). To build both formats locally:

```pwsh
packaging/windows/build-installer.ps1
# Or reuse a ZIP already built from this checkout:
packaging/windows/build-installer.ps1 -ZipPath Copperline-X.Y.Z-win-x64.zip
```

Pass `-Target aarch64-pc-windows-msvc` for ARM64. The installer opens with
Inno's install-mode dialog: per-user (the recommended default, no elevation,
`%LOCALAPPDATA%\Programs\Copperline`) or all users (elevated,
`C:\Program Files\Copperline`, shared shortcuts, HKLM uninstall entry);
`/CURRENTUSER` and `/ALLUSERS` answer it on the command line. It adds Start
menu and optional desktop shortcuts and registers an uninstaller. Its stable
Inno `AppId` allows later installers to update the same installation, in the
mode it was installed in, without asking again. Uninstall removes
only shipped files and shortcuts, preserving user-created configuration,
saves and media. Release builds sign the installer and the portable
executables; see [Code signing](#code-signing).

CI silently installs each architecture on its native runner, once with
Setup's default per-user mode and once with `/ALLUSERS`, checks every
installed payload file against the ZIP, verifies shortcuts and the uninstall
registration, reinstalls with no mode flag (which must reuse the earlier
mode) to restore a missing tool while preserving user files, boots the installed
emulator on the bundled AROS ROM from outside the checkout, starts both
command-line tools, then uninstalls and checks removal and data preservation.
Logs and the boot screenshot are workflow artifacts. The release job waits
for these checks as well as ZIP boot smoke, unit tests and golden renders
on both architectures before attaching all four packages. Manual runs with
`release_tag` also attach both formats to an existing release.

The installer smoke test requires PowerShell 7. To reproduce it on a clean
Windows VM, install PowerShell 7 first:

```pwsh
winget install --id Microsoft.PowerShell --source winget
```

Then run the test with `pwsh`:

```pwsh
pwsh -File packaging/windows/test-installer.ps1 `
  -InstallerPath Copperline-X.Y.Z-win-x64-setup.exe `
  -ZipPath Copperline-X.Y.Z-win-x64.zip `
  -WorkDir "$env:TEMP\copperline-installer-smoke"
```

Run it from an elevated prompt: the all-users leg installs into Program
Files. Add `-Mode CurrentUser` to run only the per-user leg without
elevation. The test refuses an existing installation in either mode and
keeps logs, the screenshots and preserved user-file fixtures for inspection.

### Code signing

Free code signing provided by [SignPath.io](https://signpath.io/),
certificate by [SignPath Foundation](https://signpath.org/), through its
open-source programme; Windows names SignPath Foundation as the publisher.
The programme's terms require a public code signing policy, published at
<https://copperline.dev/code-signing/> (`code-signing/index.html` in the
website repository), and the words "Code signing policy" on the download and
release pages: keep the site's footer and Windows download links, and end
each GitHub release's notes with a link to the policy.

On a `v*` tag push, each architecture's build job makes two signing requests
in turn:

1. `windows-zip` signs `copperline.exe`, `copperline-ctl.exe` and
   `copperline-import-uae.exe` inside the portable ZIP.
2. `windows-installer` signs the installer, which is built from the signed
   ZIP so the installed executables carry the same signatures.

Each release-signing request waits up to an hour for an approver to approve
it in SignPath, so a release needs four approvals: both architectures' ZIP
requests arrive together, then both installer requests.
`packaging/windows/check-signatures.ps1` requires a trusted, timestamped
signature on every executable before the signed file replaces the unsigned
one, so the smoke tests and the release attach all work on the signed files.
A request that is rejected or times out fails its build job; re-run the
failed jobs to submit it again.

The artifact configurations live in `packaging/windows/signpath/` for
review, but SignPath reads its own copies: after changing one, paste it into
the SignPath project's artifact configuration of the same slug. They sign
only executables whose version details say product Copperline, publisher
CopperlineHQ and the Cargo version as product version, matched exactly;
`build.rs` and `copperline.iss` write those, and the zip and installer smoke
tests check them on every pull request, so a mismatch shows up long before
release signing. Inno Setup pads Setup's version strings with spaces to
fixed widths, which would never match, so `build-installer.ps1` removes the
padding after compiling.

The workflow reads the SignPath organization ID from the repository variable
`SIGNPATH_ORGANIZATION_ID` and an API token for a SignPath user with
submitter rights from the secret `SIGNPATH_API_TOKEN`; the project, policy
and configuration slugs are written into `.github/workflows/windows.yml`.
SignPath's connector also reads the run and its artifacts through the
[SignPath GitHub App](https://github.com/apps/signpath), which must stay
installed on the repository; without it every signing request fails with
"Failed to retrieve GitHub App token".
Without the variable and the secret, a tag build fails instead of releasing unsigned
packages. To release unsigned packages anyway (for example while SignPath is
unavailable), run the `Windows` workflow by hand with `release_tag` set and
`signing: none`.

To try the whole signing path without an approval, run the `Windows`
workflow by hand on a branch with `signing: test-signing`. SignPath then signs
with its test certificate, which Windows does not trust, and the run attaches
nothing. Do this after changing an artifact configuration or the signing
steps.

Inno Setup's uninstaller (`unins000.exe` in the install folder) is not
signed. Inno signs it only by running a sign tool in the middle of
compiling, and SignPath signs only files a workflow step has already
uploaded as an artifact. It runs from the local disk, so
SmartScreen never checks it, but uninstalling an all-users installation
shows a UAC prompt without a verified publisher.

## macOS disk image

The prebuilt macOS download is a disk image (`packaging/macos/`): a
drag-to-Applications `Copperline.app` wrapped in a `.dmg`. The `macOS` workflow
builds each architecture's binary on its own `macos-latest` runner, joins them
into the bundle in a package job, and, on a `v*` tag, attaches
`Copperline-X.Y.Z-macos-universal.dmg` to the GitHub Release automatically.
Homebrew (above) remains the build-from-source channel; the disk image is the
no-compiler alternative.

The app bundle is a universal binary (the workflow builds both
`aarch64-apple-darwin` and `x86_64-apple-darwin` and `lipo`-joins them), so one
download runs natively on Apple Silicon and Intel. The bundled AROS ROM lives in
`Contents/Resources/aros`, which `romsearch.rs` probes, so it runs out of the
box. A release's slices are both built with profile-guided optimisation;
see [Profile-guided optimisation](#profile-guided-optimisation). The image is
ad-hoc signed (required for the arm64 slice to launch) but is
intentionally NOT Developer ID signed or notarized, so first launch trips
Gatekeeper; the right-click-Open workaround is in the image's `README.txt`. To
build one by hand on a macOS host:

```sh
./packaging/macos/build-dmg.sh
```

A hand build makes both slices plain. To match the release, build each
slice the way the workflow's build job does
(`tools/pgo-build.sh --target <target>` with the three `--bin` arguments;
on Apple Silicon the x86-64 one needs Rosetta), copy each target's three
binaries from `target/<target>/release/` to `<dir>/<target>/`, and run the
script with `PREBUILT_DIR=<dir>`.

## Libretro cores

The `Libretro` workflow builds and tests Linux x86-64, macOS Apple Silicon,
and Windows x86-64 cores. On a `v*` tag, it attaches a versioned ZIP for
each platform to the GitHub Release. Each ZIP includes the core, its
`.info` file, WHDLoad support archives, licences, and installation notes.
These cores are loaded manually in RetroArch; see `docs/guide/libretro.md`.

Before announcing the release, confirm the DMG, AppImage, network helper,
both Windows installers and ZIPs, PDF manual, and all three libretro ZIPs are
attached, and that the browser and documentation publishing workflows have passed.

## Profile-guided optimisation

`tools/pgo-build.sh` builds the release binaries twice: an instrumented
build, training runs of it (`tools/pgo-train.sh`), then the build that ships,
optimised from the merged profile. The training boots the bundled AROS ROM,
a set of `timing-test` probes and `guest/osbench`, all files in this
repository, so it runs on a hosted runner with no Kickstart or disk image.
The script runs under bash on Linux and macOS and under Git Bash on
Windows. The measured gain, the reasoning behind the training set and the
check that the emulated machine is unchanged are in
`docs/internals/jit-performance.md`, "Profile-guided release builds".

Which packages use it, and when:

| Package | PGO | How |
|---|---|---|
| Linux AppImage, net helper and tools tarballs | every run of the `AppImage` workflow | `build-appimage.sh` calls `tools/pgo-build.sh`. This is the run that shows first when a change breaks the training. |
| macOS disk image, both slices | `v*` tags and manual runs of the `macOS` workflow | The build job calls `tools/pgo-build.sh --target` for each slice. The arm64 one trains natively; the x86-64 one is cross-compiled and trains under Rosetta. Branch and pull request runs build plain. |
| Windows installer and ZIP, both architectures | `v*` tags and manual runs of the `Windows` workflow | The build job passes `-Pgo` to `build-zip.ps1`, which runs `tools/pgo-build.sh` under Git for Windows' bash. Branch and pull request runs build plain. |
| Libretro cores | no | The core is a shared library with no command line to train through: it would need its own instrumented build, driven by a libretro frontend. |
| Homebrew | no | It builds on the user's machine with Homebrew's Rust, which has no `llvm-profdata`. |
| Browser build | no | The toolchain has no profiling runtime for `wasm32-unknown-unknown`. |

macOS and Windows keep plain builds for branches and pull requests because
of what the profile-guided build costs there. On the macOS runner, which
has 7 GB of memory, an uncached slice takes about 50 minutes and a
profile-guided one about two and a half hours (its instrumented build
alone took 92 minutes), and nothing a profile-guided build compiles can
come from the build cache, since every crate is built against a profile
that is new each run. Expect a release's macOS and Windows packages hours
after the tag, not minutes.
The price is that those two workflows take the profile-guided path only at
a release. Before tagging, run each by hand on the release branch (Actions
tab, "Run workflow"; for `Windows` leave `release_tag` empty and set
`signing` to `none`) and let it finish: that is the same build the tag
will make, and its packages are smoke-tested the same way.

What has and has not been run: the script has run end to end on Linux
x86-64, on Apple Silicon for both macOS targets (the x86-64 one under
Rosetta) and on an Intel Mac. On the hosted runners the Linux and macOS
arm64 jobs have each got through the instrumented build and the training,
and neither has yet finished a profile-guided final build: the first
attempts ran out of memory on Linux and out of time on macOS, which the
link limit and the longer timeout are there for. The Windows path (Git
Bash, both architectures) was written without a Windows machine and has
not been run at all; the first manual run of the `Windows` workflow is its
test.

Rules for changing it:

- The training set stays free of anything that cannot be committed. A
  training run that fails stops the build, so a change that breaks a probe
  on one of the training machines shows up in the `AppImage` workflow.
- PGO must not change what the emulated machine does. After changing the
  script, the training set or the toolchain's major LLVM, repeat the
  save-state comparison in `docs/internals/jit-performance.md` before a
  release.
- Code no training run reaches gets nothing from the profile, and is built
  as a plain release build builds it (the profile is merged with
  `--sparse`). When a new subsystem becomes a host-time cost for users,
  give the training set a run that reaches it.
- The `AROS performance gate` compares plain release builds and says nothing
  about the profile. Re-measure with the recipe in that chapter when the
  training set changes.

## Crate packaging

`cargo package --offline` can be used to inspect and verify the source archive
layout after the dependencies are cached. The published `m68k` dependency is
crates.io-compatible and needs no path-dependency exception.
