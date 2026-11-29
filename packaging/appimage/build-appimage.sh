#!/usr/bin/env bash
# Build a Copperline AppImage: a single self-contained, no-install binary
# that runs across Linux distributions. Run from a Linux host (or CI); see
# .github/workflows/appimage.yml.
#
# What it does:
#   1. Builds the release binaries with the pinned dependency graph and
#      profile-guided optimisation (tools/pgo-build.sh): an instrumented
#      build, training runs on files in this repository, then the build
#      that ships. That needs rustc's own llvm-profdata (rustup component
#      add llvm-tools) and about three times the build time;
#      COPPERLINE_PGO=0 skips it for a plain release build.
#   2. Stages an AppDir laid out like a /usr prefix, so romsearch.rs finds
#      the bundled AROS ROM via <bindir>/../share/copperline/aros.
#   3. Uses linuxdeploy to pull in the direct shared-library dependencies
#      (ALSA, udev, X11/Wayland, etc.) and wrap the AppDir into an AppImage.
#   4. Tars the companions that cannot live inside a single-entry-point
#      AppImage: the net helper (with its setup/unit files) and the
#      command-line tools (copperline-ctl, copperline-import-uae), each as
#      its own release asset.
#
# Notes:
#   - The GPU stack (Mesa/Vulkan/libGL) is deliberately NOT bundled; the
#     wgpu/pixels render path uses the host driver, which is what linuxdeploy's
#     default exclude list expects. Bundling those libraries breaks on hosts
#     with a different driver.
#   - Build on the OLDEST glibc you intend to support (an old runner image or
#     container); an AppImage built against a newer glibc will not start on
#     older systems.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "$here/../.." && pwd)"
linux_meta="$repo_root/packaging/linux"
cd "$repo_root"

appdir="$repo_root/AppDir"
arch="$(uname -m)"
tools_dir="${LINUXDEPLOY_DIR:-$repo_root/.appimage-tools}"
linuxdeploy="$tools_dir/linuxdeploy-$arch.AppImage"

# Where Cargo puts its output, resolved once for the build and the staging
# below: with CARGO_TARGET_DIR set, the checkout's own target/ may hold
# older binaries, or none.
cargo_target_dir="${CARGO_TARGET_DIR:-$repo_root/target}"
if [ "${COPPERLINE_PGO:-1}" = "0" ]; then
  echo "==> Building release binaries (no PGO)"
  cargo build --release --locked
  bin_dir="$cargo_target_dir/release"
else
  echo "==> Building release binaries (PGO)"
  tools/pgo-build.sh
  # pgo-build.sh names the host triple explicitly, which moves Cargo's
  # output from <target>/release to <target>/<triple>/release.
  bin_dir="$cargo_target_dir/$(rustc -vV | sed -n 's/^host: //p')/release"
fi

echo "==> Staging AppDir"
rm -rf "$appdir"
install -Dm755 "$bin_dir/copperline" "$appdir/usr/bin/copperline"
# The AppImage cannot retain file capabilities itself. Ship the narrowly
# privileged Linux bridge helper and its setup/unit files inside the image;
# `copperline --install-net-helper` copies the helper to /usr/libexec and gives
# only that copy CAP_NET_RAW.
net_helper_dir="$appdir/usr/libexec/copperline"
install -Dm755 "$bin_dir/copperline-net-helper" \
  "$net_helper_dir/copperline-net-helper"
install -Dm755 packaging/linux/copperline-net-helper-setup \
  "$net_helper_dir/copperline-net-helper-setup"
install -Dm644 packaging/linux/copperline-net-helper.service \
  "$net_helper_dir/copperline-net-helper.service"
install -Dm644 packaging/linux/copperline-net-helper.socket \
  "$net_helper_dir/copperline-net-helper.socket"

# Bundled AROS open-source Kickstart replacement (default boot ROM).
# romsearch.rs looks under <prefix>/share/copperline/aros relative to the
# binary; in the AppImage that resolves to usr/share/copperline/aros.
install -Dm644 assets/aros/aros-amiga-m68k-rom.bin \
  "$appdir/usr/share/copperline/aros/aros-amiga-m68k-rom.bin"
install -Dm644 assets/aros/aros-amiga-m68k-ext.bin \
  "$appdir/usr/share/copperline/aros/aros-amiga-m68k-ext.bin"
# The AROS licence, provenance notes and acknowledgements travel with the
# ROM, as in the macOS and Windows packages.
for f in LICENSE README.md ACKNOWLEDGEMENTS; do
  install -Dm644 "assets/aros/$f" "$appdir/usr/share/copperline/aros/$f"
done
# Copperline's own licence.
install -Dm644 LICENSE "$appdir/usr/share/licenses/copperline/LICENSE"
install -Dm644 assets/egui/THIRD_PARTY_FONTS.txt \
  "$appdir/usr/share/copperline/THIRD_PARTY_FONTS.txt"

# Bundled open CD32 FMV cartridge ROM (fitted by fmv = true on the CD32 profile).
install -Dm644 assets/fmv/copperline-fmv.rom \
  "$appdir/usr/share/copperline/fmv/copperline-fmv.rom"
install -Dm644 assets/fmv/README.md \
  "$appdir/usr/share/copperline/fmv/README.md"

# Bundled open-source A4091 autoboot ROM (default when a config fits an A4091
# without naming a ROM); romsearch.rs looks under share/copperline/a4091.
install -Dm644 assets/a4091/a4091_cdfs.rom \
  "$appdir/usr/share/copperline/a4091/a4091_cdfs.rom"
install -Dm644 assets/a4091/README.md \
  "$appdir/usr/share/copperline/a4091/README.md"
install -Dm644 assets/a4091/THIRD_PARTY_NOTICES.txt \
  "$appdir/usr/share/copperline/a4091/THIRD_PARTY_NOTICES.txt"

# Copperline's open A2091/A590 autoboot ROM.
install -Dm644 assets/a2091/copperline-a2091.rom \
  "$appdir/usr/share/copperline/a2091/copperline-a2091.rom"
install -Dm644 assets/a2091/README.md \
  "$appdir/usr/share/copperline/a2091/README.md"
install -Dm644 assets/a2091/THIRD_PARTY_NOTICES.txt \
  "$appdir/usr/share/copperline/a2091/THIRD_PARTY_NOTICES.txt"

# Bundled open-source lide.device autoboot ROM and CD-filesystem bank
# (default for a fitted [lide] board without a named rom/rom_bank2);
# romsearch.rs looks under share/copperline/lide.
install -Dm644 assets/lide/lide.rom \
  "$appdir/usr/share/copperline/lide/lide.rom"
install -Dm644 assets/lide/lide-atbus.rom \
  "$appdir/usr/share/copperline/lide/lide-atbus.rom"
install -Dm644 assets/lide/cdfs.rom \
  "$appdir/usr/share/copperline/lide/cdfs.rom"
install -Dm644 assets/lide/README.md \
  "$appdir/usr/share/copperline/lide/README.md"
install -Dm644 assets/lide/THIRD_PARTY_NOTICES.txt \
  "$appdir/usr/share/copperline/lide/THIRD_PARTY_NOTICES.txt"

# Bundled HRTMon freezer-cartridge image (default for [cartridge] model =
# "hrtmon" without a named rom); romsearch.rs looks under
# share/copperline/hrtmon.
install -Dm644 assets/hrtmon/hrtmon.rom \
  "$appdir/usr/share/copperline/hrtmon/hrtmon.rom"
install -Dm644 assets/hrtmon/README.md \
  "$appdir/usr/share/copperline/hrtmon/README.md"
install -Dm644 assets/hrtmon/LICENSE \
  "$appdir/usr/share/copperline/hrtmon/LICENSE"

# WHDLoad support archives (direct WHDLoad boot, src/whdload.rs); fetched
# with pinned checksums, shipped unmodified with their provenance README.
# whdload::find_whdboot_assets looks under share/copperline/whdboot.
tools/fetch-whdload.sh
install -Dm644 assets/whdboot/WHDLoad_usr.lha \
  "$appdir/usr/share/copperline/whdboot/WHDLoad_usr.lha"
install -Dm644 assets/whdboot/skick346.lha \
  "$appdir/usr/share/copperline/whdboot/skick346.lha"
install -Dm644 assets/whdboot/README.md \
  "$appdir/usr/share/copperline/whdboot/README.md"

# Linux desktop integration metadata.
install -Dm644 "$linux_meta/dev.copperline.Copperline.desktop" \
  "$appdir/usr/share/applications/dev.copperline.Copperline.desktop"
install -Dm644 "$linux_meta/dev.copperline.Copperline.xml" \
  "$appdir/usr/share/mime/packages/dev.copperline.Copperline.xml"
install -Dm644 "$linux_meta/dev.copperline.Copperline.metainfo.xml" \
  "$appdir/usr/share/metainfo/dev.copperline.Copperline.metainfo.xml"
install -Dm644 assets/brand/copperline-icon.png \
  "$appdir/usr/share/icons/hicolor/256x256/apps/dev.copperline.Copperline.png"

echo "==> Fetching linuxdeploy"
mkdir -p "$tools_dir"
if [ ! -x "$linuxdeploy" ]; then
  # A tagged release checked against its published digest, not the mutable
  # "continuous" build: what this tool emits is the artifact that ships.
  # To update, change the tag and take the digests from the release's
  # asset list (gh api repos/linuxdeploy/linuxdeploy/releases/tags/TAG).
  linuxdeploy_tag=1-alpha-20251107-1
  case "$arch" in
    x86_64) linuxdeploy_sha256=c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d ;;
    aarch64) linuxdeploy_sha256=620095110d693282b8ebeb244a95b5e911cf8f65f76c88b4b47d16ae6346fcff ;;
    *) echo "no pinned linuxdeploy digest for $arch" >&2; exit 1 ;;
  esac
  curl -fsSL -o "$linuxdeploy.download" \
    "https://github.com/linuxdeploy/linuxdeploy/releases/download/$linuxdeploy_tag/linuxdeploy-$arch.AppImage"
  echo "$linuxdeploy_sha256  $linuxdeploy.download" | sha256sum --check --strict -
  chmod +x "$linuxdeploy.download"
  mv "$linuxdeploy.download" "$linuxdeploy"
fi

echo "==> Building AppImage"
export VERSION="${VERSION:-$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)}"
# OUTPUT controls the final file name; default mirrors the Homebrew/version
# convention so release assets are self-describing.
export OUTPUT="${OUTPUT:-Copperline-$VERSION-$arch.AppImage}"

"$linuxdeploy" \
  --appdir "$appdir" \
  --executable "$appdir/usr/bin/copperline" \
  --desktop-file "$appdir/usr/share/applications/dev.copperline.Copperline.desktop" \
  --icon-file "$appdir/usr/share/icons/hicolor/256x256/apps/dev.copperline.Copperline.png" \
  --output appimage

# Standalone network-helper companion for native installs that do not use
# the AppImage. It contains no emulator or ROM assets.
helper_bundle="Copperline-$VERSION-$arch-net-helper"
helper_stage="$repo_root/target/$helper_bundle"
rm -rf "$helper_stage"
mkdir -p "$helper_stage"
install -m755 "$bin_dir/copperline-net-helper" \
  "$helper_stage/copperline-net-helper"
install -m755 packaging/linux/copperline-net-helper-setup \
  "$helper_stage/copperline-net-helper-setup"
install -m644 packaging/linux/copperline-net-helper.service \
  "$helper_stage/copperline-net-helper.service"
install -m644 packaging/linux/copperline-net-helper.socket \
  "$helper_stage/copperline-net-helper.socket"
tar -C "$repo_root/target" -czf "$repo_root/$helper_bundle.tar.gz" "$helper_bundle"

# Command-line companions: the control-protocol / MCP / DAP client that the
# VS Code extension and coding agents run, and the WinUAE/Amiberry/FS-UAE
# config converter. An AppImage has one entry point, so they ship as a
# separate tarball; copperline-ctl finds the emulator through COPPERLINE_BIN
# (the AppImage path) or PATH when there is no copperline next to it.
tools_bundle="Copperline-$VERSION-$arch-tools"
tools_stage="$repo_root/target/$tools_bundle"
rm -rf "$tools_stage"
mkdir -p "$tools_stage"
install -m755 "$bin_dir/copperline-ctl" "$tools_stage/copperline-ctl"
install -m755 "$bin_dir/copperline-import-uae" \
  "$tools_stage/copperline-import-uae"
install -m644 LICENSE "$tools_stage/LICENSE"
install -m644 packaging/linux/copperline-tools-README.txt "$tools_stage/README.txt"
install -m755 packaging/linux/copperline-desktop-setup "$tools_stage/copperline-desktop-setup"
tar -C "$repo_root/target" -czf "$repo_root/$tools_bundle.tar.gz" "$tools_bundle"

echo "==> Built $OUTPUT, $helper_bundle.tar.gz and $tools_bundle.tar.gz"
