<#
.SYNOPSIS
    Bumps the Bloom project version across all relevant files.

.DESCRIPTION
    Updates the shared VERSION file, which PKGBUILD's pkgver() and the CI
    installer build (makensis /DVERSION=...) read, and the version of the Rust
    workspace in Cargo.toml and Cargo.lock.
    Optionally commits and creates an annotated tag.

.PARAMETER Version
    The new version in X.Y.Z format (e.g. 0.4.0).

.PARAMETER Tag
    If set, commits changes and creates an annotated tag.

.EXAMPLE
    .\scripts\bump-version.ps1 0.4.0
    .\scripts\bump-version.ps1 0.4.0 -Tag
#>
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [ValidatePattern('^\d+\.\d+\.\d+$')]
    [string]$Version,

    [switch]$Tag
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot

Write-Host "Bumping version to $Version" -ForegroundColor Cyan

# --- VERSION ---
$versionPath = Join-Path $repoRoot 'VERSION'
Set-Content $versionPath "$Version`n" -NoNewline
Write-Host "  Updated VERSION" -ForegroundColor Green

# --- Cargo.toml and Cargo.lock ---
# The program's own version. Every Bloom crate inherits it.
$cargoToml = Join-Path $repoRoot 'Cargo.toml'
$text = [IO.File]::ReadAllText($cargoToml)
$bumped = [regex]::new('(?m)(?<=^\[workspace\.package\]\r?\n(?:(?!\[).*\r?\n)*?version = ")[^"]*').Replace($text, $Version, 1)
[IO.File]::WriteAllText($cargoToml, $bumped)
$cargoLock = Join-Path $repoRoot 'Cargo.lock'
$text = [IO.File]::ReadAllText($cargoLock)
[IO.File]::WriteAllText($cargoLock, [regex]::Replace($text, '(?m)(?<=^name = "bloom(-[a-z]+)?"\r?\nversion = ")[^"]*', $Version))
Write-Host "  Updated Cargo.toml and Cargo.lock" -ForegroundColor Green

Write-Host "`n========================================" -ForegroundColor Cyan
Write-Host " Version bumped to $Version" -ForegroundColor Cyan
Write-Host "========================================" -ForegroundColor Cyan

# --- Generate release notes ---
Write-Host "`nGenerating release notes..." -ForegroundColor Cyan
& "$PSScriptRoot\generate-release-notes.ps1" -Version $Version

if ($Tag) {
    Write-Host "`nCommitting and tagging..." -ForegroundColor Cyan
    Push-Location $repoRoot
    git add -A
    git commit -m "release: v$Version"
    $releaseNotesPath = Join-Path $repoRoot "RELEASE_NOTES.md"
    git tag -a "v$Version" -F $releaseNotesPath
    Pop-Location

    Write-Host "`n Next steps:" -ForegroundColor Yellow
    Write-Host "  1. Push to trigger the release CI:" -ForegroundColor White
    Write-Host "     git push origin main v$Version" -ForegroundColor Gray
    Write-Host "  2. CI will automatically create a GitHub Release 'Bloom v$Version'" -ForegroundColor White
    Write-Host "     with versioned Windows and Linux artifacts." -ForegroundColor White
}
else {
    Write-Host "`n Next steps:" -ForegroundColor Yellow
    Write-Host "  1. Review the changes:  git diff" -ForegroundColor White
    Write-Host "  2. Commit:              git add -A && git commit -m `"release: v$Version`"" -ForegroundColor White
    Write-Host "  3. Tag:                 git tag -a v$Version -F RELEASE_NOTES.md" -ForegroundColor White
    Write-Host "  4. Push:                git push origin main v$Version" -ForegroundColor White
    Write-Host "`n  Or re-run with -Tag to do steps 2-3 automatically:" -ForegroundColor Gray
    Write-Host "     .\scripts\bump-version.ps1 $Version -Tag" -ForegroundColor Gray
}
