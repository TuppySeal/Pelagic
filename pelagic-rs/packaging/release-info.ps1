# Puts a built installer's facts on the website: version, file name, size, download address and SHA-256, between the
# rust-download marks in website\index.html. Run it after build.ps1, publish the GitHub release (tag rust-v<version>)
# with that same file, and only then publish the website. This script uploads nothing.
#   release-info.ps1 [-Setup dist\PelagicProjectMantaSetup-<version>.exe]
param([string]$Setup, [string]$Page)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$version = (Select-String -Path "$root\Cargo.toml" -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if (-not $Setup) { $Setup = "$root\dist\PelagicProjectMantaSetup-$version.exe" }
if (-not $Page) { $Page = Join-Path (Split-Path $root) 'website\index.html' }
if (-not (Test-Path $Setup)) { throw "no installer at $Setup (build it with packaging\build.ps1)" }
$file = Get-Item $Setup
if ($file.Name -ne "PelagicProjectMantaSetup-$version.exe") { throw "$($file.Name) is not the installer of version $version" }

$hash = (Get-FileHash $file.FullName -Algorithm SHA256).Hash.ToLower()
$size = [string]::Format([Globalization.CultureInfo]::InvariantCulture, '{0:0.0} MB', $file.Length / 1MB)
$repo = 'https://github.com/TuppySeal/Pelagic/releases'
$block = @"
        <div class="row">
          <a class="btn big" href="$repo/download/rust-v$version/$($file.Name)"><svg><use href="#dl"/></svg>Download the preview for Windows</a>
          <span class="meta">$($file.Name) &middot; $size &middot; Windows 10 &amp; 11 (64-bit) &middot;
            <a href="$repo/tag/rust-v$version">Release notes</a></span>
        </div>
        <p class="meta">SHA-256: <code>$hash</code></p>
"@

$utf8 = New-Object Text.UTF8Encoding($false)
$html = [IO.File]::ReadAllText($Page, $utf8)
$marks = New-Object Text.RegularExpressions.Regex('(?s)(<!-- rust-download:start[^>]*-->)(.*?)([ \t]*<!-- rust-download:end -->)')
if ($marks.Matches($html).Count -ne 1) { throw "$Page needs exactly one pair of rust-download marks" }
$newline = if ($html.Contains("`r`n")) { "`r`n" } else { "`n" }
$block = ($block -replace "`r", '') -replace "`n", $newline
$html = $marks.Replace($html, [Text.RegularExpressions.MatchEvaluator] {
    param($m) $m.Groups[1].Value + $newline + $block + $newline + $m.Groups[3].Value })
$html = $html -replace '(<h2>Pelagic: Project Manta )[0-9.]+(</h2>)', "`${1}$version`${2}"
[IO.File]::WriteAllText($Page, $html, $utf8)
"website updated for $($file.Name): $size, SHA-256 $hash"
