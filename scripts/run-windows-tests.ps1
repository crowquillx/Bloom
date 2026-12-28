<#
.SYNOPSIS
    Runs the tests of every crate on Windows.

.DESCRIPTION
    Build with build.ps1 -BuildTests first, which also installs the libmpv that
    the embedded playback tests load.

.PARAMETER Filter
    Only run tests whose name contains this text.
#>

param (
    [string]$BuildDir = "build-windows",
    [string]$InstallDir = "install-windows",
    [ValidateSet("Release", "Debug")][string]$Config = "Release",
    [string]$Filter = ""
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "MpvFelCapability.ps1")

$projectRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$buildRoot = if ([System.IO.Path]::IsPathRooted($BuildDir)) { $BuildDir } else { Join-Path $projectRoot $BuildDir }
$installRoot = if ([System.IO.Path]::IsPathRooted($InstallDir)) { $InstallDir } else { Join-Path $projectRoot $InstallDir }

# The same flags as build.ps1, or Cargo would build everything again.
$env:CARGO_TARGET_DIR = $buildRoot
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = "-C target-feature=+crt-static"
$env:BLOOM_PINNED_MPV_DESCRIBE = (Get-BloomDependencyPins).mpv.describe

$mpvDll = Join-Path $installRoot "bin\libmpv-2.dll"
if (Test-Path $mpvDll) {
    $env:BLOOM_LIBMPV = $mpvDll
} else {
    Write-Warning "No libmpv in $installRoot; the tests that need it do nothing."
}

$cargoArgs = @("test", "--locked", "--workspace", "--no-fail-fast", "--target", "x86_64-pc-windows-msvc")
if ($Config -eq "Release") { $cargoArgs += "--release" }
if (-not [string]::IsNullOrWhiteSpace($Filter)) { $cargoArgs += $Filter }

Push-Location $projectRoot
try {
    Write-Host "cargo $($cargoArgs -join ' ')" -ForegroundColor Cyan
    & cargo @cargoArgs
    exit $LASTEXITCODE
} finally {
    Pop-Location
}
