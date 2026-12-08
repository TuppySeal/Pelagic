# Builds the Rust Pelagic in release mode and wraps it into dist\PelagicProjectMantaSetup-<version>.exe.
#
# The versions are pinned: the compiler by rust-toolchain.toml, the crates by Cargo.lock. Nothing needs to be in
# Cargo's cache beforehand: the crates are fetched first (-Offline skips that and uses only what is cached).
# Needs rustup, llvm-mingw (set LLVM_MINGW to its folder, or unpack it into %USERPROFILE%\.cargo) and, unless
# -SkipInstaller is given, Inno Setup 6 (set ISCC to ISCC.exe if it is somewhere unusual). See README.md.
# A missing icon, manifest, WebView2 loader or output file stops the build.
param([switch]$Offline, [switch]$SkipInstaller)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot

function Invoke-Cargo { & cargo @args; if ($LASTEXITCODE) { throw "cargo $($args[0]) failed" } }

$llvm = $env:LLVM_MINGW
if (-not $llvm) {
    $llvm = (Get-ChildItem "$env:USERPROFILE\.cargo" -Directory -Filter 'llvm-mingw-*-ucrt-x86_64' -ErrorAction SilentlyContinue |
        Sort-Object Name | Select-Object -Last 1).FullName
}
if (-not $llvm -and (Get-Command x86_64-w64-mingw32-clang -ErrorAction SilentlyContinue)) {
    $llvm = Split-Path (Split-Path (Get-Command x86_64-w64-mingw32-clang).Source)
}
if (-not $llvm -or -not (Test-Path "$llvm\bin\x86_64-w64-mingw32-clang.exe")) {
    throw 'llvm-mingw not found: set LLVM_MINGW to its folder (see README.md)'
}
# a cargo that is already on the PATH is the one the caller wants
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH" }
$env:PATH = "$llvm\bin;$env:PATH"

$env:CARGO_BUILD_TARGET = 'x86_64-pc-windows-gnullvm'
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER = 'x86_64-w64-mingw32-clang'
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = "$root\target-me" }
$env:PELAGIC_REQUIRE_RESOURCES = '1'

Push-Location $root
try {
    # with the GNU host toolchain, build scripts link with the gcc that ships inside it
    $sysroot = & rustc --print sysroot
    if ($LASTEXITCODE) { throw 'rustc did not run' }
    $gcc = "$sysroot\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained\x86_64-w64-mingw32-gcc.exe"
    if (-not $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER -and (Test-Path $gcc)) {
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = $gcc
    }

    $version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
    if (-not $Offline) { Invoke-Cargo fetch --locked }
    Invoke-Cargo build --release --locked --offline

    $bin = Join-Path $env:CARGO_TARGET_DIR "$env:CARGO_BUILD_TARGET\release"
    foreach ($file in 'pelagic.exe', 'WebView2Loader.dll') {
        if (-not (Test-Path (Join-Path $bin $file))) { throw "the build did not produce $file in $bin" }
    }
    $built = (Get-Item (Join-Path $bin 'pelagic.exe')).VersionInfo.ProductVersion
    if ($built -ne $version) { throw "pelagic.exe says version '$built', Cargo.toml says '$version'" }
    $env:LLVM_MINGW = $llvm
    & "$PSScriptRoot\notices.ps1" -Out (Join-Path $bin 'THIRD-PARTY-NOTICES.txt') -Target $env:CARGO_BUILD_TARGET
    "built Pelagic $version in $bin"

    if ($SkipInstaller) { return }
    $iscc = @($env:ISCC, "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe") |
        Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
    if (-not $iscc) { throw 'Inno Setup 6 not found (or use -SkipInstaller)' }
    & $iscc /Q "/DBin=$bin" "/DAppVersion=$version" "$PSScriptRoot\pelagic-rs.iss"
    if ($LASTEXITCODE) { throw 'Inno Setup failed' }
    $setup = "$root\dist\PelagicProjectMantaSetup-$version.exe"
    if (-not (Test-Path $setup)) { throw "Inno Setup did not produce $setup" }
    $hash = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
    Set-Content -LiteralPath "$setup.sha256" -Encoding ascii -Value "$hash  $(Split-Path $setup -Leaf)"
    "installer: $setup"
    "SHA-256:   $hash"
} finally { Pop-Location }
