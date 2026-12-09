# Homebrew formula for Copperline.
#
# This repository doubles as its own Homebrew tap. Because it builds from
# source, the resulting binary is compiled on the user's machine and is not
# subject to macOS Gatekeeper quarantine -- no Security & Privacy override is
# ever needed. Install with:
#
#   brew tap copperlinehq/copperline https://github.com/CopperlineHQ/Copperline
#   brew trust copperlinehq/copperline
#   brew install copperline
#
# Homebrew 7 and later load formulae only from taps you have trusted, which
# is what `brew trust` records; older releases have no such command.
#
# or build the in-development tree directly:
#
#   brew install --HEAD copperline
#
# When tagging a release, update both `url` and `sha256` below. Compute the
# checksum from the tagged tarball:
#
#   curl -fsSL https://github.com/CopperlineHQ/Copperline/archive/refs/tags/vX.Y.Z.tar.gz | shasum -a 256
class Copperline < Formula
  desc "Cycle-driven Amiga emulator (OCS/ECS/AGA) written in Rust"
  homepage "https://copperline.dev/"
  url "https://github.com/CopperlineHQ/Copperline/archive/refs/tags/v1.3.0.tar.gz"
  sha256 "5fe04744c04bfa9fe81bb62a9f7ace664f1033bd03f08a6383475fc6e10a84a8"
  license "GPL-3.0-or-later"
  head "https://github.com/CopperlineHQ/Copperline.git", branch: "main"

  depends_on "rust" => :build
  # cpal's Core Audio host binds AudioHardwareCreateProcessTap, new in 14.2;
  # Homebrew can only express the major release (see
  # packaging/macos/Info.plist.in for the exact floor).
  depends_on macos: :sonoma

  # WHDLoad support archives for the direct WHDLoad boot (src/whdload.rs).
  # Both are freely redistributable and shipped unmodified; checksums are
  # pinned in step with tools/fetch-whdload.sh. whdload.de publishes
  # WHDLoad_usr.lha as a rolling latest-release file, so a new upstream
  # WHDLoad release means reviewing it and bumping the hash everywhere the
  # fetch script's header lists.
  resource "whdload" do
    url "https://www.whdload.de/whdload/WHDLoad_usr.lha", using: :nounzip
    sha256 "725b9255e6f55c57a57b2dd52dec221b223df5560d29153607088ffff6ae1bc1"
  end

  resource "skick" do
    url "https://copperline.dev/assets/third-party/skick/3.46/skick346.lha", using: :nounzip
    sha256 "02b4d01852d12ab391c6469064f917221a0f7319fd0b3ba6c359403ec1d59f96"
  end

  def install
    # Cargo.lock is committed; std_cargo_args passes --locked so the build
    # uses the pinned dependency graph.
    #
    # Only the programs every other package ships (the macOS disk image, the
    # Windows ZIP, the AppImage and its tools tarball). The release profile
    # links each binary with fat LTO and one codegen unit, a link can take
    # close to 8 GB, and Cargo runs them side by side, so every extra binary
    # costs time and memory. A bare `cargo install` would also link the
    # other default-feature binaries (flyer-convert, a second GUI program,
    # flyerclip, and copperline-net-helper, which only does anything on
    # Linux); with them this build ran past an hour on the 7 GB GitHub
    # runner.
    system "cargo", "install", *std_cargo_args,
           "--bin", "copperline",
           "--bin", "copperline-ctl",
           "--bin", "copperline-import-uae"

    # Older stable source archives predate the shared inspector UI.
    if (buildpath/"assets/egui/THIRD_PARTY_FONTS.txt").exist?
      pkgshare.install "assets/egui/THIRD_PARTY_FONTS.txt"
    end

    # Install the bundled AROS open-source Kickstart replacement (the default
    # boot ROM) where the binary looks for it: <prefix>/share/copperline/aros.
    # AROS is APL-licensed and freely redistributable, unlike a real Kickstart.
    (pkgshare/"aros").install Dir["assets/aros/*"]

    # The freely redistributable FMV cartridge ROM that fmv = true fits on the
    # CD32 profile.
    (pkgshare/"fmv").install Dir["assets/fmv/*"]

    # Install the bundled open-source A4091 autoboot ROM (default when a config
    # fits an A4091 without naming a ROM): <prefix>/share/copperline/a4091.
    (pkgshare/"a4091").install Dir["assets/a4091/*"]

    # Copperline's open A2091/A590 autoboot ROM.
    (pkgshare/"a2091").install Dir["assets/a2091/*"]

    # Install the bundled open-source lide.device autoboot ROM and
    # CD-filesystem bank (default for a fitted [lide] board without a named
    # rom/rom_bank2): <prefix>/share/copperline/lide.
    (pkgshare/"lide").install Dir["assets/lide/*"]

    # The bundled HRTMon freezer-cartridge image (default for [cartridge]
    # model = "hrtmon" without a named rom): <prefix>/share/copperline/hrtmon.
    (pkgshare/"hrtmon").install Dir["assets/hrtmon/*"]

    # WHDLoad support archives: <prefix>/share/copperline/whdboot, where
    # whdload::find_whdboot_assets looks, with the provenance README beside
    # them. The stable formula can briefly point at a release made before a
    # newly added optional payload, while HEAD already contains it. Use the
    # source-tree marker so both revisions remain installable.
    if (buildpath/"assets/whdboot/README.md").exist?
      (pkgshare/"whdboot").install "assets/whdboot/README.md"
      resource("whdload").stage { (pkgshare/"whdboot").install "WHDLoad_usr.lha" }
      resource("skick").stage { (pkgshare/"whdboot").install "skick346.lha" }
    end
  end

  test do
    # --help prints usage to stderr and exits 0 without opening a window,
    # which proves the binary built and links against its GUI/audio stack.
    assert_match "Amiga emulator", shell_output("#{bin}/copperline --help 2>&1")
  end
end
