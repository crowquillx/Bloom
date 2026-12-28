<#
.SYNOPSIS
    Builds Bloom on Windows.

.DESCRIPTION
    Fetches and verifies the pinned libmpv, builds the release program with
    Cargo, and puts both in the install directory.

.PARAMETER BuildDir
    Cargo's target directory. Default is "build-windows".

.PARAMETER InstallDir
    Where Bloom.exe and libmpv go, below "bin". Default is "install-windows".

.PARAMETER Config
    Release or Debug. Default is "Release".

.PARAMETER BuildChannel
    Build metadata channel: stable or dev.

.PARAMETER BuildId
    Ordered build identifier embedded in the application. Default is VERSION.

.PARAMETER BuildTests
    Also build the tests of every crate.

.PARAMETER Clean
    Remove the build and install directories first.

.EXAMPLE
    .\scripts\build.ps1
#>

param (
    [string]$BuildDir = "build-windows",
    [string]$InstallDir = "install-windows",
    [ValidateSet("Release", "Debug")][string]$Config = "Release",
    [ValidateSet("stable", "dev")][string]$BuildChannel = "stable",
    [string]$BuildId = "",
    [bool]$AutoFetchMpvSdk = $true,
    # Fail (instead of warn) when the libmpv runtime lacks Dolby Vision
    # Profile 7 FEL support or is not the pinned SDK. CI/release builds set it.
    [switch]$RequireFelCapableMpv,
    [switch]$BuildTests,
    [switch]$Clean
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "MpvFelCapability.ps1")
$projectRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

if ([string]::IsNullOrWhiteSpace($BuildId)) {
    $BuildId = (Get-Content (Join-Path $projectRoot "VERSION") -Raw).Trim()
}

function Resolve-ProjectPath {
    param([string]$Path)
    if ([System.IO.Path]::IsPathRooted($Path)) { return $Path }
    return Join-Path $projectRoot $Path
}

function Test-CommandExists {
    param ($Command)
    $null -ne (Get-Command $Command -ErrorAction SilentlyContinue)
}

function Get-FirstExistingPath {
    param([string[]]$Candidates)
    foreach ($candidate in $Candidates) {
        if (-not [string]::IsNullOrWhiteSpace($candidate) -and (Test-Path $candidate)) {
            return (Resolve-Path $candidate).Path
        }
    }
    return $null
}

function Get-PinnedMpvSdkStamp {
    $pins = Get-BloomDependencyPins
    return "$($pins.mpv.windows_sdk_version) $($pins.mpv.windows_sdk_sha256)".ToLowerInvariant()
}

function Test-PinnedMpvSdkStamp {
    param([string]$SdkRoot)
    $stampPath = Join-Path $SdkRoot "bloom-mpv-sdk.stamp"
    if (-not (Test-Path $stampPath)) {
        return $false
    }
    return (Get-Content $stampPath -Raw).Trim() -eq (Get-PinnedMpvSdkStamp)
}

function Resolve-MpvSdkRoot {
    $roots = @()

    foreach ($envVar in @("MPV_ROOT", "MPV_DIR", "LIBMPV_ROOT")) {
        $value = [Environment]::GetEnvironmentVariable($envVar)
        if (-not [string]::IsNullOrWhiteSpace($value)) {
            $roots += $value
        }
    }

    $roots += (Join-Path $projectRoot "third_party\mpv\mpv-sdk")
    $roots += (Join-Path $projectRoot "third_party\mpv")
    $roots += "C:\ProgramData\chocolatey\lib\mpv\tools\mpv"
    $roots += "C:\ProgramData\chocolatey\bin"

    $mpvExe = Get-Command mpv.exe -ErrorAction SilentlyContinue
    if ($mpvExe) {
        $mpvDir = Split-Path -Path $mpvExe.Source -Parent
        $roots += $mpvDir
        $roots += (Split-Path -Path $mpvDir -Parent)
    }

    $pinnedSdkRoot = Join-Path $projectRoot "third_party\mpv\mpv-sdk"
    $staleExtraction = (Test-Path $pinnedSdkRoot) -and -not (Test-PinnedMpvSdkStamp -SdkRoot $pinnedSdkRoot)
    foreach ($root in ($roots | Select-Object -Unique)) {
        if ([string]::IsNullOrWhiteSpace($root) -or -not (Test-Path $root)) {
            continue
        }
        # An extraction left behind by an older pin must never be reused.
        if ($root -eq $pinnedSdkRoot -and $staleExtraction) {
            Write-Host "Ignoring stale mpv SDK extraction (pin changed): $root" -ForegroundColor Yellow
            continue
        }

        $hasHeader = Get-FirstExistingPath -Candidates @(
            (Join-Path $root "include\mpv\client.h"),
            (Join-Path $root "mpv\client.h")
        )
        if ($hasHeader) {
            return (Resolve-Path $root).Path
        }

        $nestedSdk = Get-ChildItem -Path $root -Directory -Recurse -ErrorAction SilentlyContinue |
            Where-Object { -not ($staleExtraction -and $_.FullName.StartsWith($pinnedSdkRoot, [System.StringComparison]::OrdinalIgnoreCase)) } |
            Where-Object { Test-Path (Join-Path $_.FullName "include\mpv\client.h") } |
            Select-Object -First 1
        if ($nestedSdk) {
            return $nestedSdk.FullName
        }
    }

    return $null
}

function Resolve-MpvRuntimeDll {
    param([string]$MpvRoot)
    return Get-FirstExistingPath -Candidates @(
        (Join-Path $MpvRoot "bin\libmpv-2.dll"),
        (Join-Path $MpvRoot "bin\mpv-2.dll"),
        (Join-Path $MpvRoot "bin\mpv.dll"),
        (Join-Path $MpvRoot "lib\libmpv-2.dll"),
        (Join-Path $MpvRoot "lib\mpv-2.dll"),
        (Join-Path $MpvRoot "lib\mpv.dll"),
        (Join-Path $MpvRoot "libmpv-2.dll"),
        (Join-Path $MpvRoot "mpv-2.dll"),
        (Join-Path $MpvRoot "mpv.dll")
    )
}

function Fetch-MpvSdk {
    param([string]$DestinationRoot)

    if (-not (Test-Path $DestinationRoot)) {
        New-Item -ItemType Directory -Path $DestinationRoot | Out-Null
    }

    $dependencies = Get-BloomDependencyPins
    $mpvReleaseTag = $dependencies.mpv.windows_release_tag
    $mpvSdkVersion = $dependencies.mpv.windows_sdk_version
    $mpvSdkSha256 = $dependencies.mpv.windows_sdk_sha256
    $mpvSdkFile = "mpv-dev-x86_64-$mpvSdkVersion.7z"
    # shinchiro only keeps about 30 days of releases, so the pin lists a Bloom
    # mirror first and the upstream release second. Every source is verified
    # against the same SHA-256 below; the order only affects availability.
    $downloadUrls = @($dependencies.mpv.windows_sdk_urls)
    if ($downloadUrls.Count -eq 0) {
        $downloadUrls = @("https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/$mpvReleaseTag/$mpvSdkFile")
    }

    $downloadPath = Join-Path $DestinationRoot $mpvSdkFile
    if (Test-Path $downloadPath) {
        Write-Host "Using cached pinned mpv-dev SDK archive: $mpvSdkFile" -ForegroundColor Cyan
    } else {
        $downloaded = $false
        foreach ($downloadUrl in $downloadUrls) {
            Write-Host "Attempting to fetch pinned mpv-dev SDK: $downloadUrl" -ForegroundColor Cyan
            & curl.exe -fL --proto "=https" --retry 3 --retry-all-errors --output $downloadPath $downloadUrl
            if ($LASTEXITCODE -eq 0) {
                $downloaded = $true
                break
            }
            Remove-Item -Force $downloadPath -ErrorAction SilentlyContinue
            Write-Warning "Download failed from $downloadUrl"
        }
        if (-not $downloaded) {
            throw "Failed to download $mpvSdkFile from any pinned source: $($downloadUrls -join ', ')"
        }
    }

    $downloadedFile = Get-Item $downloadPath -ErrorAction Stop
    if ($downloadedFile.Length -lt 1048576) {
        Remove-Item -Force $downloadPath -ErrorAction SilentlyContinue
        throw "Downloaded file is unexpectedly small ($($downloadedFile.Length) bytes): $downloadPath"
    }

    if ([string]::IsNullOrWhiteSpace($mpvSdkSha256)) {
        throw "Dependency manifest is missing the required windows_sdk_sha256 pin."
    }

    Write-Host "Verifying mpv-dev SDK SHA256 checksum..." -ForegroundColor Cyan
    $actualHash = (Get-FileHash -Algorithm SHA256 -Path $downloadPath).Hash
    $expectedHash = $mpvSdkSha256.ToUpperInvariant()
    if ($actualHash -ne $expectedHash) {
        Remove-Item -Force $downloadPath -ErrorAction SilentlyContinue
        throw "mpv-dev SDK SHA256 mismatch: expected $expectedHash, got $actualHash. Archive removed: $downloadPath"
    }
    Write-Host "Checksum verified: $actualHash" -ForegroundColor Gray

    $extractRoot = Join-Path $DestinationRoot "mpv-sdk"
    if (Test-Path $extractRoot) {
        Remove-Item -Recurse -Force $extractRoot
    }
    New-Item -ItemType Directory -Path $extractRoot | Out-Null

    if (-not (Test-CommandExists 7z)) {
        throw "7z is required to extract pinned mpv-dev .7z archives. Install 7-Zip or set MPV_ROOT manually."
    }
    & 7z x $downloadPath "-o$extractRoot" -y | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to extract $mpvSdkFile with 7z."
    }

    $mpvRootCandidate = Get-ChildItem -Path $extractRoot -Directory -Recurse -ErrorAction SilentlyContinue |
        Where-Object { Test-Path (Join-Path $_.FullName "include\mpv\client.h") } |
        Select-Object -First 1

    Set-Content -Path (Join-Path $extractRoot "bloom-mpv-sdk.stamp") -Value (Get-PinnedMpvSdkStamp) -NoNewline
    if ($mpvRootCandidate) {
        return $mpvRootCandidate.FullName
    }
    if (Test-Path (Join-Path $extractRoot "include\mpv\client.h")) {
        return $extractRoot
    }

    throw "Extracted mpv-dev SDK does not contain include\mpv\client.h"
}

# Returns the verified libmpv DLL. Bloom opens it at run time, so the SDK's
# headers and import library are not needed.
function Get-VerifiedMpvDll {
    $resolvedRoot = Resolve-MpvSdkRoot
    if (-not $resolvedRoot -and $AutoFetchMpvSdk) {
        $resolvedRoot = Fetch-MpvSdk -DestinationRoot (Join-Path $projectRoot "third_party\mpv")
    }
    if (-not $resolvedRoot) {
        throw "No libmpv SDK found. Set MPV_ROOT, or leave AutoFetchMpvSdk on."
    }
    Write-Host "Using MPV_ROOT: $resolvedRoot" -ForegroundColor Gray

    $runtimeDll = Resolve-MpvRuntimeDll -MpvRoot $resolvedRoot
    if (-not $runtimeDll) {
        throw "No libmpv runtime DLL found under $resolvedRoot."
    }
    Assert-MpvDllFelCapability -DllPath $runtimeDll -RequirePinned:$RequireFelCapableMpv `
        -WarnOnly:(-not $RequireFelCapableMpv) | Out-Null
    return $runtimeDll
}

if (-not (Test-CommandExists cargo)) {
    throw "cargo is not on PATH. Install Rust from https://rustup.rs with the MSVC toolchain."
}

$BuildDir = Resolve-ProjectPath $BuildDir
$InstallDir = Resolve-ProjectPath $InstallDir
if ($Clean) {
    foreach ($directory in @($BuildDir, $InstallDir)) {
        if (Test-Path $directory) {
            Write-Host "Removing '$directory'..." -ForegroundColor Yellow
            Remove-Item -Path $directory -Recurse -Force
        }
    }
}

$mpvDll = Get-VerifiedMpvDll

# Read at compile time by bloom-updates and bloom-mpv.
$env:BLOOM_BUILD_CHANNEL = $BuildChannel
$env:BLOOM_BUILD_ID = $BuildId
$env:BLOOM_PINNED_MPV_DESCRIBE = (Get-BloomDependencyPins).mpv.describe
$env:CARGO_TARGET_DIR = $BuildDir
# Link the C runtime in, so Bloom needs no Visual C++ redistributable.
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = "-C target-feature=+crt-static"

$target = "x86_64-pc-windows-msvc"
$profileArgs = @()
if ($Config -eq "Release") { $profileArgs += "--release" }
Push-Location $projectRoot
try {
    Write-Host "Building Bloom ($Config, $BuildChannel, $BuildId)..." -ForegroundColor Cyan
    & cargo build --locked --package bloom --target $target @profileArgs
    if ($LASTEXITCODE -ne 0) { throw "Build failed." }
    if ($BuildTests) {
        & cargo test --locked --workspace --no-run --target $target @profileArgs
        if ($LASTEXITCODE -ne 0) { throw "Building the tests failed." }
    }
} finally {
    Pop-Location
}

$binDir = Join-Path $InstallDir "bin"
New-Item -ItemType Directory -Path $binDir -Force | Out-Null
$built = Join-Path $BuildDir (Join-Path $target (Join-Path $Config.ToLowerInvariant() "bloom.exe"))
Copy-Item -Path $built -Destination (Join-Path $binDir "Bloom.exe") -Force
# libmpv-2.dll is the first name Bloom looks for beside itself.
Copy-Item -Path $mpvDll -Destination (Join-Path $binDir "libmpv-2.dll") -Force

Write-Host "Build complete: $binDir" -ForegroundColor Green
