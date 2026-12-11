#!/usr/bin/env pwsh
# Build a Copperline Windows release zip: a portable, no-install bundle that
# runs without administrator rights. Run on a Windows host (or CI); see
# .github/workflows/windows.yml.
#
# What it does:
#   1. Builds the release binary for the requested MSVC target (x86-64 by
#      default, ARM64 with -Target aarch64-pc-windows-msvc) with the pinned
#      dependency graph. The CRT is statically linked (see .cargo/config.toml),
#      so the bundle needs no Visual C++ Redistributable. With -Pgo the build
#      is profile-guided, as a release's is: tools/pgo-build.sh, run under
#      Git for Windows' bash, makes an instrumented build, trains it and
#      builds again with the profile. That needs rustc's llvm-tools component
#      (rustup component add llvm-tools) and takes about three times as
#      long.
#   2. Stages a folder holding copperline.exe, the copperline-ctl.exe
#      control/debug-adapter client and the copperline-import-uae.exe config
#      converter, with a sibling aros\ directory, which is the first location
#      romsearch.rs probes, so the bundled AROS ROM is found with no
#      configuration; the other bundled ROM assets (fmv\, a4091\, a2091\,
#      lide\, hrtmon\) sit beside it the same way.
#   3. Zips the folder into Copperline-<version>-win-<x64|arm64>.zip,
#      mirroring the AppImage/Homebrew version naming so release assets are
#      self-describing.
param(
    [string]$Target = "x86_64-pc-windows-msvc",
    [switch]$Pgo
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$repoRoot = (Resolve-Path (Join-Path $here "..\..")).Path
Set-Location $repoRoot

$target = $Target
$arch = switch ($target) {
    "x86_64-pc-windows-msvc" { "x64" }
    "aarch64-pc-windows-msvc" { "arm64" }
    default { throw "unsupported target $target" }
}

# Version from Cargo.toml, matching the AppImage/Homebrew naming convention.
$version = (Select-String -Path "Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
$stageName = "Copperline-$version-win-$arch"
$stage = Join-Path $repoRoot $stageName
$zipPath = Join-Path $repoRoot "$stageName.zip"

& (Join-Path $here "enable-clang.ps1") -Target $target

# Git for Windows' bash, for tools/pgo-build.sh. Not whichever bash is first
# on PATH: System32\bash.exe is the WSL launcher. git.exe sits one or two
# directories below the installation root, which has bin\bash.exe.
function Find-GitBash {
    $roots = @()
    $git = Get-Command git -ErrorAction SilentlyContinue
    if ($git) {
        $dir = Split-Path -Parent $git.Source
        for ($i = 0; $i -lt 3 -and $dir; $i++) {
            $roots += $dir
            $dir = Split-Path -Parent $dir
        }
    }
    if ($env:ProgramFiles) { $roots += Join-Path $env:ProgramFiles "Git" }
    foreach ($root in $roots) {
        $candidate = Join-Path $root "bin\bash.exe"
        if (Test-Path $candidate) { return $candidate }
    }
    throw "a profile-guided build needs Git for Windows for its bash; install it or build without -Pgo"
}

if ($Pgo) {
    Write-Host "==> Building release binary ($target, profile-guided)"
    $bash = Find-GitBash
    # A checkout with core.autocrlf on gives the scripts CRLF line endings,
    # which bash reads as part of each command.
    foreach ($shellScript in @("tools\pgo-build.sh", "tools\pgo-train.sh")) {
        if ((Get-Content -Raw $shellScript) -match "`r`n") {
            throw "$shellScript has CRLF line endings; check out with core.autocrlf false, as .github/workflows/windows.yml does"
        }
    }
    # Same output directory as the plain build below: the script names the
    # target explicitly too. It builds every default binary, as cargo does.
    & $bash "tools/pgo-build.sh" --target $target
    if ($LASTEXITCODE -ne 0) { throw "tools/pgo-build.sh failed" }
} else {
    Write-Host "==> Building release binary ($target)"
    cargo build --release --locked --target $target
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
}

# Both builds use Cargo's output directory. A separate target/ in the
# checkout may still contain binaries from an earlier release.
# Cargo writes UTF-8 JSON even when the Windows console uses an OEM
# code page. Decode the pipe explicitly without changing console settings.
$info = [System.Diagnostics.ProcessStartInfo]::new("cargo", "metadata --locked --no-deps --format-version 1")
$info.WorkingDirectory = $repoRoot
$info.UseShellExecute = $false
$info.RedirectStandardOutput = $true
$info.StandardOutputEncoding = [System.Text.Encoding]::UTF8
$process = [System.Diagnostics.Process]::Start($info)
try {
    $metadata = $process.StandardOutput.ReadToEnd()
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) { throw "cargo metadata failed" }
} finally {
    $process.Dispose()
}
$binDir = Join-Path ($metadata | ConvertFrom-Json).target_directory "$target\release"

Write-Host "==> Staging $stageName"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
$arosDir = Join-Path $stage "aros"
New-Item -ItemType Directory -Force -Path $arosDir | Out-Null

Copy-Item -LiteralPath (Join-Path $binDir "copperline.exe") -Destination (Join-Path $stage "copperline.exe")
# Command-line companions built by the same cargo invocation (both are
# default-feature binaries): the control-protocol / MCP / DAP client that the
# VS Code extension and coding agents run, and the WinUAE/Amiberry/FS-UAE
# config converter. copperline-ctl finds the emulator next to itself, so the
# three must stay siblings.
foreach ($tool in @("copperline-ctl.exe", "copperline-import-uae.exe")) {
    Copy-Item -LiteralPath (Join-Path $binDir $tool) -Destination (Join-Path $stage $tool)
}
Copy-Item "assets\egui\THIRD_PARTY_FONTS.txt" (Join-Path $stage "THIRD_PARTY_FONTS.txt")

# Bundled AROS open-source Kickstart replacement (the default boot ROM).
# romsearch.rs probes a sibling aros\ next to the executable first. Ship the
# license/readme/acknowledgements next to the ROM halves as redistribution
# requires.
foreach ($f in @(
    "aros-amiga-m68k-rom.bin",
    "aros-amiga-m68k-ext.bin",
    "LICENSE",
    "README.md",
    "ACKNOWLEDGEMENTS")) {
    Copy-Item "assets\aros\$f" (Join-Path $arosDir $f)
}

# Bundled open CD32 FMV cartridge ROM (fitted by fmv = true on the CD32 profile).
$fmvDir = Join-Path $stage "fmv"
New-Item -ItemType Directory -Force -Path $fmvDir | Out-Null
foreach ($f in @("copperline-fmv.rom", "README.md")) {
    Copy-Item (Join-Path "assets\fmv" $f) (Join-Path $fmvDir $f)
}

# Bundled open-source A4091 autoboot ROM (default when a config fits an A4091
# without naming a ROM); romsearch.rs probes a sibling a4091\ next to the exe.
$a4091Dir = Join-Path $stage "a4091"
New-Item -ItemType Directory -Force -Path $a4091Dir | Out-Null
foreach ($f in @("a4091_cdfs.rom", "README.md", "THIRD_PARTY_NOTICES.txt")) {
    Copy-Item (Join-Path "assets\a4091" $f) (Join-Path $a4091Dir $f)
}

# Copperline's open A2091/A590 autoboot ROM.
$a2091Dir = Join-Path $stage "a2091"
New-Item -ItemType Directory -Force -Path $a2091Dir | Out-Null
foreach ($f in @("copperline-a2091.rom", "README.md", "THIRD_PARTY_NOTICES.txt")) {
    Copy-Item (Join-Path "assets\a2091" $f) (Join-Path $a2091Dir $f)
}

# Bundled open-source lide.device autoboot ROM and CD-filesystem bank
# (default for a fitted [lide] board without a named rom/rom_bank2);
# romsearch.rs probes a sibling lide\ next to the exe.
$lideDir = Join-Path $stage "lide"
New-Item -ItemType Directory -Force -Path $lideDir | Out-Null
foreach ($f in @("lide.rom", "lide-atbus.rom", "cdfs.rom", "README.md", "THIRD_PARTY_NOTICES.txt")) {
    Copy-Item (Join-Path "assets\lide" $f) (Join-Path $lideDir $f)
}

# Bundled HRTMon freezer-cartridge image (default for [cartridge] model =
# "hrtmon" / --cartridge hrtmon without a named rom); romsearch.rs probes a
# sibling hrtmon\ next to the exe. GPL-2.0-or-later: ship its notice and
# license.
$hrtmonDir = Join-Path $stage "hrtmon"
New-Item -ItemType Directory -Force -Path $hrtmonDir | Out-Null
foreach ($f in @("hrtmon.rom", "README.md", "LICENSE")) {
    Copy-Item (Join-Path "assets\hrtmon" $f) (Join-Path $hrtmonDir $f)
}

# WHDLoad support archives (direct WHDLoad boot, src/whdload.rs); fetched
# with checksums pinned in step with tools/fetch-whdload.sh (the sh script
# does not run on Windows runners) and shipped unmodified next to the exe,
# where whdload::find_whdboot_assets probes a sibling whdboot\ directory.
$whdbootSources = @(
    @{ Url = "https://www.whdload.de/whdload/WHDLoad_usr.lha"
       Sha256 = "725b9255e6f55c57a57b2dd52dec221b223df5560d29153607088ffff6ae1bc1" },
    @{ Url = "https://copperline.dev/assets/third-party/skick/3.46/skick346.lha"
       Sha256 = "02b4d01852d12ab391c6469064f917221a0f7319fd0b3ba6c359403ec1d59f96" }
)
$whdbootAssets = "assets\whdboot"
foreach ($src in $whdbootSources) {
    $file = Join-Path $whdbootAssets (Split-Path $src.Url -Leaf)
    if (-not (Test-Path $file) -or
        (Get-FileHash $file -Algorithm SHA256).Hash.ToLower() -ne $src.Sha256) {
        Write-Host "==> Fetching $($src.Url)"
        Invoke-WebRequest -Uri $src.Url -OutFile $file
        $got = (Get-FileHash $file -Algorithm SHA256).Hash.ToLower()
        if ($got -ne $src.Sha256) {
            throw "checksum mismatch for $($src.Url): expected $($src.Sha256), got $got"
        }
    }
}
$whdbootDir = Join-Path $stage "whdboot"
New-Item -ItemType Directory -Force -Path $whdbootDir | Out-Null
foreach ($f in @("WHDLoad_usr.lha", "skick346.lha", "README.md")) {
    Copy-Item (Join-Path $whdbootAssets $f) (Join-Path $whdbootDir $f)
}

# Top-level docs and an example config to get users started.
Copy-Item "copperline.example.toml" $stage
Copy-Item "LICENSE" (Join-Path $stage "LICENSE.txt")
Copy-Item "packaging\windows\README.txt" (Join-Path $stage "README.txt")

Write-Host "==> Zipping $zipPath"
if (Test-Path $zipPath) { Remove-Item -Force $zipPath }
Compress-Archive -Path $stage -DestinationPath $zipPath -CompressionLevel Optimal

Write-Host "==> Built $stageName.zip"
