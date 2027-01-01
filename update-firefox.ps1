#Requires -Version 7
# Move Gecko (`:engine install gecko`) to another Firefox release: writes the version and
# the installer's checksum into crates/desktop/src/engines/gecko/release.rs. Firefox fixes
# security holes every few weeks, so a stale one is a risk. The update-firefox workflow runs
# this weekly and opens a PR; run it by hand to bump sooner. Defaults to the latest release;
# -Version picks a specific one.
[CmdletBinding()]
param([string]$Version)
$ErrorActionPreference = 'Stop'
if (-not $Version) {
    $Version = (Invoke-RestMethod 'https://product-details.mozilla.org/1.0/firefox_versions.json').LATEST_FIREFOX_VERSION
}
if ($Version -notmatch '^\d+(\.\d+)+$') { throw "'$Version' isn't a Firefox release." }

$sums = Invoke-RestMethod "https://archive.mozilla.org/pub/firefox/releases/$Version/SHA256SUMS"
$file = [regex]::Escape("win64/en-US/Firefox Setup $Version.exe")
if ($sums -notmatch "(?m)^([0-9a-f]{64})\s+$file\s*$") {
    throw "Firefox $Version has no checksum for its Windows installer."
}
$sha = $Matches[1]

$path = Join-Path $PSScriptRoot 'crates/desktop/src/engines/gecko/release.rs'
$text = [IO.File]::ReadAllText($path)
if ($text -notmatch 'const VERSION: &str = "([^"]+)"') { throw "No VERSION in $path." }
$old = $Matches[1]
if (-not $PSBoundParameters.ContainsKey('Version') -and [version]$Version -lt [version]$old) {
    throw "Mozilla's latest release ($Version) is older than the current one ($old)."
}
$text = $text -replace '(const VERSION: &str = ")[^"]+', "`${1}$Version"
$text = $text -replace '(const SHA256: &str = ")[^"]+', "`${1}$sha"
[IO.File]::WriteAllText($path, $text)
Write-Host "Gecko runs on Firefox $Version (was $old)."
