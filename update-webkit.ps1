#Requires -Version 7
# Move WebKit (`:engine install webkit`) to another of Playwright's builds: writes the
# version and the download's checksum into crates/desktop/src/engines/webkit/release.rs.
# WebKit fixes security holes all the time, so a stale one is a risk. The update-webkit
# workflow runs this weekly and opens a PR; run it by hand to bump sooner. Defaults to the
# build of the latest Playwright release; -Playwright picks another release, like 1.66.1.
[CmdletBinding()]
param([string]$Playwright)
$ErrorActionPreference = 'Stop'
if (-not $Playwright) {
    $Playwright = (Invoke-RestMethod 'https://registry.npmjs.org/playwright-core/latest').version
}
if ($Playwright -notmatch '^\d+(\.\d+)+$') { throw "'$Playwright' isn't a Playwright release." }

$list = Invoke-RestMethod "https://raw.githubusercontent.com/microsoft/playwright/v$Playwright/packages/playwright-core/browsers.json"
$webkit = $list.browsers | Where-Object name -eq 'webkit'
if ($webkit.revision -notmatch '^\d+$' -or $webkit.browserVersion -notmatch '^\d+(\.\d+)+$') {
    throw "Playwright $Playwright names no WebKit build."
}
$version = "$($webkit.browserVersion).$($webkit.revision)"

$path = Join-Path $PSScriptRoot 'crates/desktop/src/engines/webkit/release.rs'
$text = [IO.File]::ReadAllText($path)
if ($text -notmatch 'const VERSION: &str = "([^"]+)"') { throw "No VERSION in $path." }
$old = $Matches[1]
if ($old -eq $version) {
    Write-Host "WebKit is at $version already."
    return
}
if (-not $PSBoundParameters.ContainsKey('Playwright') -and [version]$version -lt [version]$old) {
    throw "Playwright's latest build ($version) is older than the current one ($old)."
}

# Playwright publishes no checksums: this is the one of the file it serves now, which CI then
# tests and every installed browser insists on.
$file = Join-Path ([IO.Path]::GetTempPath()) "webkit-$version.zip"
try {
    Invoke-WebRequest "https://cdn.playwright.dev/builds/webkit/$($webkit.revision)/webkit-win64.zip" -OutFile $file
    $sha = (Get-FileHash $file -Algorithm SHA256).Hash.ToLowerInvariant()
} finally {
    Remove-Item $file -ErrorAction Ignore
}
$text = $text -replace '(const VERSION: &str = ")[^"]+', "`${1}$version"
$text = $text -replace '(const SHA256: &str = ")[^"]+', "`${1}$sha"
[IO.File]::WriteAllText($path, $text)
Write-Host "WebKit is at $version (was $old)."
