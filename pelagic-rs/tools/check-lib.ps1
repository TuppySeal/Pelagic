# Shared by the off-screen checks (features-check.ps1): start a built Pelagic: Project Manta in test mode with a
# throwaway profile and its own DevTools port, talk to its pages, and clean up after. Dot-source it:
#   . "$PSScriptRoot\check-lib.ps1"
# The window is built off every screen and disabled (PELAGIC_TEST_OFFSCREEN); nothing here may open a visible window,
# touch the real profile (%LOCALAPPDATA%\Pelagic, %LOCALAPPDATA%\AtlasBrowser) or stop a Pelagic of the user's.
# To watch a run, when the user asks to: set PELAGIC_TEST_SCREEN=x,y,width,height (screen pixels, e.g. a whole monitor)
# before running a check. The test windows are then shown there, still disabled and never taking the focus.
$script:id = 0
$script:fails = 0
$script:app = $null
$script:work = $null
$script:cdpPort = 0

function Check($name, $ok, $detail = '') {
    if ($ok) { "PASS $name" } else { $script:fails++; "FAIL $name  [$detail]" }
}
# (Windows PowerShell hands the JSON array over as one object: assigning it first makes the caller see its elements)
function Targets { $list = Invoke-RestMethod "http://127.0.0.1:$($script:cdpPort)/json" -TimeoutSec 3; $list }
function Open-Cdp($t) {
    $ws = New-Object System.Net.WebSockets.ClientWebSocket
    $ws.ConnectAsync([Uri]$t.webSocketDebuggerUrl, [Threading.CancellationToken]::None).Wait()
    $ws
}
function Cdp($ws, $method, $params) {
    $script:id++
    $my = $script:id
    $msg = @{ id = $my; method = $method; params = $params } | ConvertTo-Json -Depth 10 -Compress
    $bytes = [Text.Encoding]::UTF8.GetBytes($msg)
    $ws.SendAsync([ArraySegment[byte]]::new($bytes), 'Text', $true, [Threading.CancellationToken]::None).Wait()
    $buf = New-Object byte[] 4194304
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
function Eval($ws, $js, [bool]$gesture = $false) {
    $o = Cdp $ws 'Runtime.evaluate' @{ expression = $js; returnByValue = $true; awaitPromise = $true; userGesture = $gesture }
    if ($o.result.exceptionDetails) { return "EXC: " + $o.result.exceptionDetails.exception.description }
    return $o.result.result.value
}
# Presses a key for real (the engine's own input, which the app trusts; a page's scripts can't make one), e.g.
# Press-Key $page 'f' 'KeyF' 70 2 for Ctrl+F (modifiers: 1 Alt, 2 Ctrl, 8 Shift). Answers aren't waited for: a page
# that the key puts out of sight never gives them (the next Cdp call skips any that did come).
function Press-Key($ws, $key, $code, $vk, $mods = 0) {
    foreach ($type in 'rawKeyDown', 'keyUp') {
        $script:id++
        $msg = @{ id = $script:id; method = 'Input.dispatchKeyEvent'; params = @{ type = $type; modifiers = $mods; key = $key; code = $code; windowsVirtualKeyCode = $vk } } | ConvertTo-Json -Depth 5 -Compress
        $bytes = [Text.Encoding]::UTF8.GetBytes($msg)
        $ws.SendAsync([ArraySegment[byte]]::new($bytes), 'Text', $true, [Threading.CancellationToken]::None).Wait()
    }
}

# Starts the app; returns the toolbar's page target and the first tab's.
#   $extra: more environment variables (removed again when the app is stopped)
#   $seed:  files to put in the profile folder first (name -> text), e.g. settings.json
#   $reuse: the folder of an earlier run to start in again (see Stop-TestApp -Keep), instead of a new one
#   $needStart: wait for the start page too (not when the tabs of an earlier run come back instead of it)
function Start-TestApp([string]$exe, [int]$port, [hashtable]$extra = @{}, [hashtable]$seed = @{}, [string]$reuse = '', [bool]$needStart = $true) {
    $script:cdpPort = $port
    $script:work = if ($reuse) { $reuse } else { Join-Path ([IO.Path]::GetTempPath()) "pelagic-check-$PID-$(Get-Random)" }
    New-Item -ItemType Directory -Force "$($script:work)\profile", "$($script:work)\downloads" | Out-Null
    foreach ($name in $seed.Keys) {
        $file = "$($script:work)\profile\$name"
        New-Item -ItemType Directory -Force (Split-Path $file) | Out-Null   # (e.g. extensions\index.json)
        [IO.File]::WriteAllText($file, [string]$seed[$name], (New-Object Text.UTF8Encoding $false))
    }
    $env:PELAGIC_HOME = "$($script:work)\profile"
    $env:PELAGIC_TEST_OFFSCREEN = '1'
    $env:PELAGIC_TEST_DOWNLOADS = "$($script:work)\downloads"
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$port"
    $script:extraKeys = @($extra.Keys)
    foreach ($k in $extra.Keys) { Set-Item "env:$k" $extra[$k] }
    # -NoNewWindow: a debug build is a console program, and without it Windows gives it a console window of its own on
    # the desktop. With it, the app shares this script's console (none is shown when the script runs hidden) and no
    # "show the window" request is passed on, so the app's off-screen window doesn't take the focus either.
    $script:app = Start-Process (Resolve-Path $exe).Path -PassThru -NoNewWindow `
        -RedirectStandardOutput "$($script:work)\app-stdout.txt" -RedirectStandardError "$($script:work)\app-stderr.txt"
    $deadline = (Get-Date).AddSeconds(90)
    $chrome = $null; $start = $null
    while ((-not $chrome -or ($needStart -and -not $start)) -and (Get-Date) -lt $deadline) {
        if ($script:app.HasExited) { throw "app ended by itself, code $($script:app.ExitCode)" }
        Start-Sleep -Milliseconds 500
        try { $t = Targets } catch { continue }
        $chrome = @($t | Where-Object { $_.type -eq 'page' -and $_.title -ceq 'Pelagic: Project Manta' -and $_.url -notlike 'http://pelagic.localhost/start*' })[0]
        $start = @($t | Where-Object { $_.type -eq 'page' -and $_.url -like 'http://pelagic.localhost/start*' })[0]
    }
    if (-not $chrome -or ($needStart -and -not $start)) {
        $seen = try { (Targets | ForEach-Object { "$($_.type) '$($_.title)' $($_.url)" }) -join ' ; ' } catch { "(no DevTools answer: $_)" }
        throw "the app did not come up. Targets: $seen"
    }
    Start-Sleep -Seconds 2
    return @{ chrome = $chrome; start = $start }
}

# Ends the app (by force, as a crash would) and the web engine processes of its folder, and removes the folder.
# -Keep: the folder stays (for a later Start-TestApp -reuse).
function Stop-TestApp([switch]$Keep) {
    if ($script:app -and -not $script:app.HasExited) { Stop-Process -Id $script:app.Id -Force -Confirm:$false; $script:app.WaitForExit(5000) | Out-Null }
    Start-Sleep -Seconds 2
    if ($script:work) {
        Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -like "*$($script:work)*" } |
            ForEach-Object { Stop-Process -Id $_.ProcessId -Force -Confirm:$false -ErrorAction SilentlyContinue }
        Start-Sleep -Seconds 1
        if (-not $Keep) { Remove-Item -LiteralPath $script:work -Recurse -Force -Confirm:$false -ErrorAction SilentlyContinue }
    }
    foreach ($k in $script:extraKeys) { Remove-Item "env:$k" -ErrorAction SilentlyContinue }
    $script:extraKeys = @()
}

# Waits for the app to end by itself (it was asked to close); true if it did. The engine's processes go with it.
function Wait-AppExit([int]$seconds = 20) {
    if (-not $script:app) { return $true }
    $ended = $script:app.WaitForExit($seconds * 1000)
    $deadline = (Get-Date).AddSeconds(15)
    while ((Get-Date) -lt $deadline) {
        $left = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -like "*$($script:work)*" })
        if ($left.Count -eq 0) { break }
        Start-Sleep -Milliseconds 500
    }
    return $ended
}

# A tab target by (part of) its URL, waiting for it to show up.
function Wait-Target([string]$like, [int]$seconds = 20) {
    $deadline = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $deadline) {
        try { $t = @(Targets | Where-Object { $_.type -eq 'page' -and $_.url -like $like })[0] } catch { $t = $null }
        if ($t) { return $t }
        Start-Sleep -Milliseconds 300
    }
    return $null
}

# Width and height of a PNG file (from its header), or 0x0.
function Png-Size([string]$path) {
    $b = [IO.File]::ReadAllBytes($path)
    if ($b.Length -lt 24 -or $b[1] -ne 0x50 -or $b[2] -ne 0x4E -or $b[3] -ne 0x47) { return @(0, 0) }
    # ([int] first: shifting a byte stays a byte in PowerShell)
    $w = ([int]$b[16] -shl 24) + ([int]$b[17] -shl 16) + ([int]$b[18] -shl 8) + [int]$b[19]
    $h = ([int]$b[20] -shl 24) + ([int]$b[21] -shl 16) + ([int]$b[22] -shl 8) + [int]$b[23]
    return @($w, $h)
}

# A tiny web server on 127.0.0.1 for test pages (and a fake AI service). $routes maps a path to
# @{ type = 'text/html'; body = '...' } or @{ script = 'param($method, $body) @{ type = ...; body = ... }' } (run per request).
# (Pages are served over http because wry drops IPC messages from file:// pages: their address isn't a valid URI.)
# $hostName: 'localhost' makes it another site than 127.0.0.1 (whose pages the engine runs in a process of their own).
function Start-WebServer([int]$webPort, [hashtable]$routes, [string]$hostName = '127.0.0.1') {
    $state = [hashtable]::Synchronized(@{ routes = $routes; log = [System.Collections.ArrayList]::Synchronized((New-Object System.Collections.ArrayList)) })
    $listener = New-Object System.Net.HttpListener
    $listener.Prefixes.Add("http://$($hostName):$webPort/")
    $listener.Start()
    $ps = [powershell]::Create()
    [void]$ps.AddScript({
        param($listener, $state)
        while ($listener.IsListening) {
            try { $ctx = $listener.GetContext() } catch { break }
            try {
                $req = $ctx.Request
                $path = $req.Url.AbsolutePath
                $body = ''
                if ($req.HasEntityBody) { $sr = New-Object IO.StreamReader($req.InputStream, [Text.Encoding]::UTF8); $body = $sr.ReadToEnd() }
                [void]$state.log.Add("$($req.HttpMethod) $path $body")
                $route = $state.routes[$path]
                $type = 'text/plain'; $text = 'not found'; $code = 404
                if ($route) {
                    $code = 200
                    if ($route.script) { $r = & ([scriptblock]::Create($route.script)) $req.HttpMethod $body; $type = $r.type; $text = $r.body }
                    else { $type = $route.type; $text = $route.body }
                }
                $bytes = [Text.Encoding]::UTF8.GetBytes([string]$text)
                $ctx.Response.StatusCode = $code
                $ctx.Response.ContentType = $type + '; charset=utf-8'
                $ctx.Response.ContentLength64 = $bytes.Length
                $ctx.Response.OutputStream.Write($bytes, 0, $bytes.Length)
            } catch { } finally { try { $ctx.Response.OutputStream.Close() } catch { } }
        }
    }).AddArgument($listener).AddArgument($state)
    $handle = $ps.BeginInvoke()
    return @{ listener = $listener; ps = $ps; handle = $handle; state = $state; url = "http://$($hostName):$webPort" }
}
function Stop-WebServer($srv) {
    if (-not $srv) { return }
    try { $srv.listener.Stop(); $srv.listener.Close() } catch { }
    try { $srv.ps.Stop(); $srv.ps.Dispose() } catch { }
}
