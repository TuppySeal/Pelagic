# Writes the license notices of what is linked into the Rust Pelagic on Windows: the crates Cargo.lock pins (their
# license files, read from Cargo's cache) and the llvm-mingw runtime. build.ps1 runs this and the installer puts the
# file next to pelagic.exe. It says nothing about the license of Pelagic itself.
param([Parameter(Mandatory)][string]$Out, [string]$Target = 'x86_64-pc-windows-gnullvm')
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }

Push-Location $root
try {
    $tree = & cargo tree --workspace --locked --offline --target $Target -e normal --prefix none --format '{p}|{l}'
    if ($LASTEXITCODE) { throw 'cargo tree failed' }
} finally { Pop-Location }

$crates = @{}
foreach ($line in $tree) {
    if ($line -notmatch '^(?<name>\S+) v(?<version>\S+)(?<extra>[^|]*)\|(?<license>.*?)( \(\*\))?$') { continue }
    $key = "$($Matches.name) $($Matches.version)"
    if ($Matches.extra -notmatch '[\\/]') { $crates[$key] = @{ folder = "$($Matches.name)-$($Matches.version)"; license = $Matches.license } }
}
if ($crates.Count -eq 0) { throw 'no crates found in the output of cargo tree' }

$texts = [ordered]@{}   # license text -> the crates that ship exactly that text
$without = @()
foreach ($key in ($crates.Keys | Sort-Object)) {
    $folder = Get-ChildItem "$cargoHome\registry\src" -Directory | ForEach-Object { Join-Path $_.FullName $crates[$key].folder } |
        Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $folder) { throw "$key is not in Cargo's cache: run cargo fetch --locked" }
    $files = @(Get-ChildItem $folder -File | Where-Object { $_.Name -match '^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE|COPYRIGHT)' } | Sort-Object Name)
    if (-not $files) { $without += "$key ($($crates[$key].license))"; continue }
    foreach ($file in $files) {
        $text = ([IO.File]::ReadAllText($file.FullName) -replace "`r", '').Trim()
        if (-not $texts.Contains($text)) { $texts[$text] = New-Object Collections.Generic.List[string] }
        $texts[$text].Add("$key ($($file.Name))")
    }
}

$rule = '=' * 100
$report = New-Object Text.StringBuilder
$null = $report.AppendLine("Third-party software in Pelagic: Project Manta (Windows build)")
$null = $report.AppendLine("")
$null = $report.AppendLine("Rust crates linked into pelagic.exe, with the license each one declares:")
foreach ($key in ($crates.Keys | Sort-Object)) { $null = $report.AppendLine("  $key  -  $($crates[$key].license)") }
$null = $report.AppendLine("")
$null = $report.AppendLine("The Rust standard library is part of pelagic.exe too (MIT OR Apache-2.0, https://www.rust-lang.org/).")
$null = $report.AppendLine("WebView2Loader.dll is Microsoft's, from the Microsoft Edge WebView2 SDK, under that SDK's license")
$null = $report.AppendLine("(https://www.nuget.org/packages/Microsoft.Web.WebView2).")
if ($without) {
    $null = $report.AppendLine("")
    $null = $report.AppendLine("These packages ship no license file of their own; their declared license applies:")
    foreach ($w in $without) { $null = $report.AppendLine("  $w") }
}
foreach ($text in $texts.Keys) {
    $null = $report.AppendLine("").AppendLine($rule).AppendLine("Applies to: $($texts[$text] -join ', ')").AppendLine($rule)
    $null = $report.AppendLine($text)
}
if ($env:LLVM_MINGW -and (Test-Path "$env:LLVM_MINGW\LICENSE.TXT")) { $llvm = $env:LLVM_MINGW }
else { $clang = Get-Command x86_64-w64-mingw32-clang -ErrorAction SilentlyContinue; if ($clang) { $llvm = Split-Path (Split-Path $clang.Source) } }
if (-not $llvm -or -not (Test-Path "$llvm\LICENSE.TXT")) { throw "llvm-mingw's LICENSE.TXT not found: set LLVM_MINGW" }
$null = $report.AppendLine("").AppendLine($rule).AppendLine("Applies to: the llvm-mingw runtime libraries linked into pelagic.exe").AppendLine($rule)
$null = $report.AppendLine([IO.File]::ReadAllText("$llvm\LICENSE.TXT"))

$parent = Split-Path $Out
if ($parent) { New-Item -ItemType Directory -Force $parent | Out-Null }
[IO.File]::WriteAllText($Out, $report.ToString(), (New-Object Text.UTF8Encoding($false)))
"third-party notices: $($crates.Count) crates, $($texts.Count) license texts, in $Out"
