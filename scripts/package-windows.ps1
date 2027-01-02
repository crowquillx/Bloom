<#
.SYNOPSIS
    Stages a portable Windows package from the install directory build.ps1 fills.

.DESCRIPTION
    Copies Bloom.exe and the pinned libmpv, records where libmpv came from,
    starts the staged program, and lists the files for the installer.
#>

param(
    [string]$InstallDir = "install-windows",
    [string]$OutputDir = "Bloom-Windows",
    # Local experiments only: stage a libmpv DLL that is not the verified,
    # FEL-capable pin (warns instead of failing).
    [switch]$AllowUnverifiedMpv
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "MpvFelCapability.ps1")
$projectRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

$installBin = Join-Path $InstallDir "bin"
foreach ($required in @("Bloom.exe", "libmpv-2.dll")) {
    if (-not (Test-Path (Join-Path $installBin $required) -PathType Leaf)) {
        throw "$required not found in $installBin. Run scripts/build.ps1 first."
    }
}

if (Test-Path $OutputDir) {
    Remove-Item -Recurse -Force $OutputDir
}
New-Item -ItemType Directory -Path $OutputDir | Out-Null
Copy-Item -Path (Join-Path $installBin "Bloom.exe") -Destination $OutputDir
Copy-Item -Path (Join-Path $installBin "libmpv-2.dll") -Destination $OutputDir

$licenses = Join-Path $OutputDir "licenses"
New-Item -ItemType Directory -Path $licenses | Out-Null
$licenseFiles = [ordered]@{
    "LICENSE"                                                      = "LICENSE"
    "THIRD_PARTY_NOTICES.md"                                       = "THIRD_PARTY_NOTICES.md"
    "packaging/CRATE-LICENSES.txt"                                 = "CRATE-LICENSES.txt"
    "crates/bloom/assets/fonts/LICENSE.txt"                        = "Fonts-LICENSE.txt"
    "crates/bloom-config/assets/mpv-fonts/LICENSE-GandhiSans.txt"  = "GandhiSans-LICENSE.txt"
    "crates/bloom-config/assets/gamepads/LICENSE"                   = "Gamepads-LICENSE"
}
foreach ($source in $licenseFiles.Keys) {
    Copy-Item -Path (Join-Path $projectRoot $source) -Destination (Join-Path $licenses $licenseFiles[$source])
}

# Releases must ship the pinned, FEL-capable libmpv. Record its provenance next
# to Bloom.exe for support/diagnostics.
$stagedMpvDll = Get-Item (Join-Path $OutputDir "libmpv-2.dll")
$mpvCapability = Assert-MpvDllFelCapability -DllPath $stagedMpvDll.FullName -RequirePinned -WarnOnly:$AllowUnverifiedMpv
$pins = Get-BloomDependencyPins
$provenance = [ordered]@{
    dll              = $stagedMpvDll.Name
    dll_sha256       = (Get-FileHash -Algorithm SHA256 -Path $stagedMpvDll.FullName).Hash.ToLowerInvariant()
    reported_mpv     = $mpvCapability.MpvVersion
    libplacebo_api   = $mpvCapability.LibplaceboApi
    fel_capable      = $mpvCapability.Capable
    sdk_version      = $pins.mpv.windows_sdk_version
    sdk_sha256       = $pins.mpv.windows_sdk_sha256
    mpv_revision     = $pins.mpv.source_revision
    stack            = $pins.mpv.windows_stack
}
$provenance | ConvertTo-Json -Depth 4 | Set-Content -Path (Join-Path $OutputDir "mpv-provenance.json") -Encoding UTF8

# Windows programs without a console return at once from `&`, so wait for them.
function Invoke-StagedBloom {
    param([string[]]$Arguments)
    $exe = (Resolve-Path (Join-Path $OutputDir "Bloom.exe")).Path
    $process = Start-Process -FilePath $exe -ArgumentList $Arguments -NoNewWindow -Wait -PassThru
    if ($process.ExitCode -ne 0) {
        throw "Bloom.exe $($Arguments -join ' ') failed with exit code $($process.ExitCode)"
    }
}
Invoke-StagedBloom @("--version")
# Decodes a frame with the staged libmpv.
Invoke-StagedBloom @("--seek-preview-helper", "--self-test")

# installer.nsi removes exactly these entries on upgrade and uninstall: every
# file, then every directory deepest-first so each is empty when it is removed.
$manifestName = "bloom-install-manifest.txt"
$stageRoot = (Resolve-Path $OutputDir).Path.TrimEnd('\', '/')
$manifestPath = Join-Path $stageRoot $manifestName
Remove-Item -Path $manifestPath -Force -ErrorAction SilentlyContinue
function Get-StagedRelativePath([string]$FullName) {
    return $FullName.Substring($stageRoot.Length).TrimStart('\', '/').Replace('/', '\')
}
$manifestFiles = Get-ChildItem -Path $stageRoot -Recurse -File |
    ForEach-Object { Get-StagedRelativePath $_.FullName }
$manifestDirs = Get-ChildItem -Path $stageRoot -Recurse -Directory |
    Sort-Object { $_.FullName.Length } -Descending |
    ForEach-Object { Get-StagedRelativePath $_.FullName }
$unsafeEntries = @($manifestFiles) + @($manifestDirs) | Where-Object { $_ -match '\.\.|[:*?]' }
if ($unsafeEntries) {
    throw "Staged paths the installer manifest cannot represent: $($unsafeEntries -join ', ')"
}
Set-Content -Path $manifestPath -Value (@($manifestFiles) + @($manifestDirs)) -Encoding ascii

Write-Host "Portable package staged at: $OutputDir" -ForegroundColor Green
