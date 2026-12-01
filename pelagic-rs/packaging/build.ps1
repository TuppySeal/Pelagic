# Builds the Rust Pelagic in release mode and wraps it into dist\PelagicRustPreviewSetup-<version>.exe.
# Needs the toolchain described in pelagic-rs\README.md (rustup + gnullvm target + llvm-mingw) and Inno Setup 6.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$lm = Get-ChildItem "$env:USERPROFILE\.cargo" -Directory -Filter 'llvm-mingw-*-ucrt-x86_64' | Sort-Object Name | Select-Object -Last 1
if (-not $lm) { throw 'llvm-mingw not found in %USERPROFILE%\.cargo (see README.md)' }
$env:PATH = "$($lm.FullName)\bin;$env:USERPROFILE\.cargo\bin;$env:PATH"
$env:CARGO_BUILD_TARGET = 'x86_64-pc-windows-gnullvm'
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER = 'x86_64-w64-mingw32-clang'
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = "$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained\x86_64-w64-mingw32-gcc.exe"
$env:CARGO_TARGET_DIR = "$root\target-me"
Push-Location $root
try {
  cargo build --release --offline
  if ($LASTEXITCODE) { throw 'cargo build failed' }
  $iscc = @("${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe") |
      Where-Object { Test-Path $_ } | Select-Object -First 1
  if (-not $iscc) { throw 'Inno Setup 6 not found' }
  & $iscc /Q "$PSScriptRoot\pelagic-rs.iss"
  if ($LASTEXITCODE) { throw 'Inno Setup failed' }
} finally { Pop-Location }
