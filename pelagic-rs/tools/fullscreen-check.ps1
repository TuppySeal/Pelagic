# Off-screen check of a page's full screen in a built Pelagic: Project Manta (throwaway profile, test mode, own port).
#   fullscreen-check.ps1 -Exe <release pelagic.exe> [-Port 9391]
# The engine never grants a page's full screen in a test window that nobody can focus (any build refuses), so the
# test sends the app the key "test_page_fullscreen_on" / "..._off" (honoured only under PELAGIC_TEST_OFFSCREEN) and
# checks what the app does: the page gets the whole window, the toolbar is put away, and F11, another tab or closing
# the tab bring everything back. The engine's own event (ContainsFullScreenElementChanged) is only checked to register.
param([string]$Exe, [int]$Port = 9391)
$ErrorActionPreference = 'Stop'
$work = Join-Path ([IO.Path]::GetTempPath()) "pelagic-fs-$PID-$(Get-Random)"
New-Item -ItemType Directory -Force "$work\profile", "$work\downloads" | Out-Null
$env:PELAGIC_HOME = "$work\profile"
$env:PELAGIC_TEST_OFFSCREEN = '1'
$env:PELAGIC_TEST_DOWNLOADS = "$work\downloads"
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
$script:id = 0
$app = $null
$fails = 0
function Check($name, $ok, $detail = '') {
    if ($ok) { "PASS $name" } else { $script:fails++; "FAIL $name  [$detail]" }
}
function Targets { Invoke-RestMethod "http://127.0.0.1:$Port/json" -TimeoutSec 3 }
function Open-Cdp($t) {
    $ws = New-Object System.Net.WebSockets.ClientWebSocket
    $ws.ConnectAsync([Uri]$t.webSocketDebuggerUrl, [Threading.CancellationToken]::None).Wait()
    $ws
}
function Eval($ws, $js, [bool]$gesture = $false) {
    $script:id++
    $my = $script:id
    $msg = @{ id = $my; method = 'Runtime.evaluate'; params = @{ expression = $js; returnByValue = $true; awaitPromise = $true; userGesture = $gesture } } | ConvertTo-Json -Depth 10 -Compress
    $bytes = [Text.Encoding]::UTF8.GetBytes($msg)
    $ws.SendAsync([ArraySegment[byte]]::new($bytes), 'Text', $true, [Threading.CancellationToken]::None).Wait()
    $buf = New-Object byte[] 1048576
    $sb = New-Object Text.StringBuilder
    while ($true) {
        $r = $ws.ReceiveAsync([ArraySegment[byte]]::new($buf), [Threading.CancellationToken]::None).Result
        [void]$sb.Append([Text.Encoding]::UTF8.GetString($buf, 0, $r.Count))
        if ($r.EndOfMessage) {
            $o = $sb.ToString() | ConvertFrom-Json
            if ($o.id -eq $my) {
                if ($o.result.exceptionDetails) { return "EXC: " + $o.result.exceptionDetails.exception.description }
                return $o.result.result.value
            }
            [void]$sb.Clear()
        }
    }
}
function Size($page) { Eval $page "innerWidth + 'x' + innerHeight" }
# a real click (trusted input, so the page has the user's activation) on a button that asks for full screen
function Click-Fullscreen($ws) {
    Eval $ws @"
(function () {
  var b = document.getElementById('__fsb');
  if (!b) { b = document.createElement('button'); b.id = '__fsb'; b.textContent = 'FS';
    b.style.cssText = 'position:fixed;left:10px;top:10px;width:90px;height:40px;z-index:99999';
    b.onclick = function () { window.__fs = 'pending'; document.documentElement.requestFullscreen().then(function () { window.__fs = 'ok'; }, function (e) { window.__fs = 'denied: ' + e; }); };
    document.body.appendChild(b); }
  window.__fs = 'none'; return 'ready';
})()
"@ | Out-Null
    foreach ($type in 'mouseMoved', 'mousePressed', 'mouseReleased') {
        Cdp $ws 'Input.dispatchMouseEvent' @{ type = $type; x = 40; y = 30; button = 'left'; buttons = 1; clickCount = 1 } | Out-Null
    }
    Start-Sleep -Milliseconds 800
    Eval $ws 'window.__fs'
}
function Cdp($ws, $method, $params) {
    $script:id++
    $my = $script:id
    $msg = @{ id = $my; method = $method; params = $params } | ConvertTo-Json -Depth 10 -Compress
    $bytes = [Text.Encoding]::UTF8.GetBytes($msg)
    $ws.SendAsync([ArraySegment[byte]]::new($bytes), 'Text', $true, [Threading.CancellationToken]::None).Wait()
    $buf = New-Object byte[] 1048576
    $sb = New-Object Text.StringBuilder
    while ($true) {
        $r = $ws.ReceiveAsync([ArraySegment[byte]]::new($buf), [Threading.CancellationToken]::None).Result
        [void]$sb.Append([Text.Encoding]::UTF8.GetString($buf, 0, $r.Count))
        if ($r.EndOfMessage) {
            $o = $sb.ToString() | ConvertFrom-Json
            if ($o.id -eq $my) { return $o }
            [void]$sb.Clear()
        }
    }
}
try {
    # -NoNewWindow: no console window of its own for a debug build (see check-lib.ps1)
    $app = Start-Process (Resolve-Path $Exe).Path -PassThru -NoNewWindow `
        -RedirectStandardOutput "$work\app-stdout.txt" -RedirectStandardError "$work\app-stderr.txt"
    $deadline = (Get-Date).AddSeconds(90)
    $chrome = $null; $start = $null
    while ((-not $chrome -or -not $start) -and (Get-Date) -lt $deadline) {
        if ($app.HasExited) { throw "app ended by itself, code $($app.ExitCode)" }
        Start-Sleep -Milliseconds 500
        try { $t = Targets } catch { continue }
        $chrome = @($t | Where-Object { $_.type -eq 'page' -and $_.title -ceq 'Pelagic: Project Manta' })[0]
        $start = @($t | Where-Object { $_.type -eq 'page' -and $_.url -like 'http://pelagic.localhost/start*' })[0]
    }
    if (-not $chrome -or -not $start) { throw 'the app did not come up' }
    Start-Sleep -Seconds 2
    $c = Open-Cdp $chrome
    $p = Open-Cdp $start
    # the test window is disabled and never focused: let the page act as if it had the focus
    Cdp $p 'Emulation.setFocusEmulationEnabled' @{ enabled = $true } | Out-Null
    "page state: " + (Eval $p "JSON.stringify({fsEnabled: document.fullscreenEnabled, focus: document.hasFocus(), vis: document.visibilityState})")
    $before = Size $p
    "before: page $before ; toolbar page visibility " + (Eval $c 'document.visibilityState')
    $w0, $h0 = $before -split 'x'

    # The engine never grants a page's full screen in a test window nobody can focus (an older build refuses too),
    # so the test tells the app what the engine would: "the page went full screen" / "left it".
    function Say($key) { Eval $c "window.ipc.postMessage(JSON.stringify({cmd: 'key', key: '$key'})); 'sent'" | Out-Null; Start-Sleep -Milliseconds 900 }

    # 1. the page goes full screen (a video's button)
    Say 'test_page_fullscreen_on'
    $in = Size $p
    $w1, $h1 = $in -split 'x'
    "page now $in ; toolbar page visibility " + (Eval $c 'document.visibilityState')
    Check 'the page gets the whole window (taller by the toolbar and bookmarks bar)' ([int]$h1 -ge [int]$h0 + 100) "$h0 -> $h1"
    Check 'the toolbar is put away' ((Eval $c 'document.visibilityState') -eq 'hidden')

    # 2. the page leaves full screen (Esc / the video's own button)
    Say 'test_page_fullscreen_off'
    $out = Size $p
    Check 'leaving puts the page back where it was' ($out -eq $before) "$before vs $out"
    Check 'the toolbar is back' ((Eval $c 'document.visibilityState') -eq 'visible')

    # 3. F11 while a page is full screen leaves it
    Say 'test_page_fullscreen_on'
    Check 'full screen again' ((Size $p) -ne $before)
    foreach ($type in 'rawKeyDown', 'keyUp') {   # a real F11: one a page makes up is ignored
        Cdp $p 'Input.dispatchKeyEvent' @{ type = $type; key = 'F11'; code = 'F11'; windowsVirtualKeyCode = 122 } | Out-Null
    }
    Start-Sleep -Seconds 1
    Check 'F11 leaves the full-screen page' ((Size $p) -eq $before) ("now " + (Size $p))
    Check 'toolbar back after F11' ((Eval $c 'document.visibilityState') -eq 'visible')

    # 4. moving to another tab ends it (here: a new tab, then back with the previous-tab key)
    Eval $c "window.ipc.postMessage(JSON.stringify({cmd: 'new_tab'})); 'sent'" | Out-Null
    Start-Sleep -Seconds 2
    Say 'test_page_fullscreen_on'
    Check 'full screen in the new tab' ((Size $p) -ne $before)
    Say 'prev_tab'
    Check 'another tab ends the full screen' ((Size $p) -eq $before) ("now " + (Size $p))
    Check 'toolbar back after changing tab' ((Eval $c 'document.visibilityState') -eq 'visible')

    # 5. closing the full-screen tab ends it
    Say 'next_tab'
    Say 'test_page_fullscreen_on'
    Check 'full screen again, in the second tab' ((Size $p) -ne $before)
    Say 'close'
    Check 'closing the tab ends the full screen' ((Size $p) -eq $before) ("now " + (Size $p))
    Check 'toolbar back after closing' ((Eval $c 'document.visibilityState') -eq 'visible')

    # the engine's full-screen hook registered in every tab without an error
    $log = if (Test-Path "$work\app-stderr.txt") { [string](Get-Content "$work\app-stderr.txt" -Raw) } else { '' }
    $log = '' + $log
    "app messages: [" + $log.Replace("`r", ' ').Replace("`n", ' ').Trim() + "]"
    Check 'the engine hook registered (no complaint about full screen)' (-not ($log -match 'full screen')) $log
} finally {
    if ($app -and -not $app.HasExited) { Stop-Process -Id $app.Id -Force -Confirm:$false; $app.WaitForExit(5000) | Out-Null }
    Start-Sleep -Seconds 2
    Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -like "*$work*" } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -Confirm:$false -ErrorAction SilentlyContinue }
    Start-Sleep -Seconds 1
    Remove-Item -LiteralPath $work -Recurse -Force -Confirm:$false -ErrorAction SilentlyContinue
}
"failures: $fails"
exit $fails


