# Smoke test of a built Pelagic: start it off screen with a throwaway profile, wait for its toolbar and start page,
# close it.
#   smoke.ps1 -Exe <pelagic.exe>
#   smoke.ps1 -Setup <setup.exe>    installs silently into a temporary folder first, and uninstalls afterwards.
#                                   Only on a CI machine: Setup would upgrade a copy that is already installed.
param([string]$Exe, [string]$Setup, [int]$Port = 9377)
$ErrorActionPreference = 'Stop'
if (-not $Exe -and -not $Setup) { throw 'give -Exe or -Setup' }
if ($Setup -and -not $env:CI) { throw '-Setup really installs (and would upgrade an installed copy): CI machines only' }

$work = Join-Path ([IO.Path]::GetTempPath()) "pelagic-smoke-$PID-$(Get-Random)"
New-Item -ItemType Directory -Force "$work\profile", "$work\downloads" | Out-Null
$app = $null
$installed = $null
try {
    if ($Setup) {
        $installed = "$work\app"
        $p = Start-Process (Resolve-Path $Setup).Path -PassThru -Wait -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES',
            '/NORESTART', "/DIR=`"$installed`""
        if ($p.ExitCode) { throw "Setup ended with code $($p.ExitCode)" }
        $Exe = "$installed\pelagic.exe"
    }
    $env:PELAGIC_HOME = "$work\profile"
    $env:PELAGIC_TEST_OFFSCREEN = '1'
    $env:PELAGIC_TEST_DOWNLOADS = "$work\downloads"
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
    $app = Start-Process (Resolve-Path $Exe).Path -PassThru
    $up = $false
    $deadline = (Get-Date).AddSeconds(90)
    while (-not $up -and (Get-Date) -lt $deadline) {
        if ($app.HasExited) { throw "Pelagic ended by itself with code $($app.ExitCode)" }
        Start-Sleep -Milliseconds 500
        try { $pages = Invoke-RestMethod "http://127.0.0.1:$Port/json" -TimeoutSec 3 } catch { continue }
        $toolbar = @($pages | Where-Object { $_.type -eq 'page' -and $_.title -ceq 'Pelagic: Project Manta' })
        $start = @($pages | Where-Object { $_.type -eq 'page' -and $_.url -like 'http://pelagic.localhost/start*' })
        $up = $toolbar.Count -gt 0 -and $start.Count -gt 0
    }
    if (-not $up) { throw 'the toolbar and start page did not come up within 90 seconds' }
    "passed: $Exe started, with its toolbar and start page"
} finally {
    # only this test's own processes: the app by id, web-engine processes by the throwaway profile in their arguments
    if ($app -and -not $app.HasExited) { Stop-Process -Id $app.Id -Force -Confirm:$false; $app.WaitForExit(5000) | Out-Null }
    Start-Sleep -Seconds 2
    Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -like "*$work*" } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -Confirm:$false -ErrorAction SilentlyContinue }
    if ($installed -and (Test-Path "$installed\unins000.exe")) {
        $u = Start-Process "$installed\unins000.exe" -PassThru -Wait -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'
        Start-Sleep -Seconds 3
        if ($u.ExitCode -or (Test-Path "$installed\pelagic.exe")) { throw 'uninstalling did not remove Pelagic' }
        'passed: uninstalled'
    }
    Start-Sleep -Seconds 1
    Remove-Item -LiteralPath $work -Recurse -Force -Confirm:$false -ErrorAction SilentlyContinue
}
