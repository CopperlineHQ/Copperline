# Make the test-bins job's checkout path lead to this job's checkout.
#
# The staged test binaries carry the path they were compiled in: fixtures
# are read from CARGO_MANIFEST_DIR and the emulator is spawned through
# CARGO_BIN_EXE_*, both fixed at compile time. Hosted windows-11-arm
# runners check out on C: or on D:, so a test job can land on the other
# drive from the job that built its binaries. When it does, the build path
# is made to reach this checkout: a junction when that drive exists here,
# or the whole drive substituted onto this one when it does not (the path
# below the drive is the same on every hosted runner).
param([Parameter(Mandatory = $true)][string]$RecordPath)

$ErrorActionPreference = "Stop"
$built = (Get-Content -Path $RecordPath -Raw).Trim()
$here = (Get-Location).Path
if ($built -eq $here -or (Test-Path $built)) { return }

$drive = Split-Path -Path $built -Qualifier
if (Test-Path "$drive\") {
    New-Item -ItemType Directory -Force -Path (Split-Path -Path $built -Parent) | Out-Null
    New-Item -ItemType Junction -Path $built -Target $here | Out-Null
} else {
    $hereDrive = Split-Path -Path $here -Qualifier
    subst $drive "$hereDrive\"
    if ($LASTEXITCODE -ne 0) { throw "subst $drive exited with $LASTEXITCODE" }
}
if (-not (Test-Path (Join-Path $built "Cargo.toml"))) {
    throw "The build checkout $built does not reach this checkout $here"
}
Write-Host "The build checkout $built now leads to $here"
