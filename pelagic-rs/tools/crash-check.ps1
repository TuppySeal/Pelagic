# Off-screen check of dark mode drawn by the web engine (features/darkpages.rs) and of what happens when part of the
# engine stops (crashes.rs): a page's process crashing, a page getting stuck, the engine's network process ending
# (and the processor cap still holding the engine: resources::CpuCap), the engine itself ending, and the problems.log
# that records them. Runs a built app in throwaway profiles (test mode, own port) against tiny local web servers; it
# only ever ends processes of its own throwaway profile.
#   crash-check.ps1 -Exe <pelagic.exe> [-Port 9404] [-Only <part of a phase name>]
param([string]$Exe, [int]$Port = 9404, [string]$Only = '')
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\check-lib.ps1"
Add-Type -AssemblyName System.Drawing
$webPort = $Port + 100
$base = "http://127.0.0.1:$webPort"
$other = "http://localhost:$($webPort + 1)"   # another site: its pages run in a process of their own
$web = $null; $web2 = $null
$script:c = $null

# ---------------------------------------------------------------------------------------------------------- helpers
function Say($key, [int]$wait = 700) {
    Eval $script:c "window.ipc.postMessage(JSON.stringify({cmd: 'key', key: '$key'})); 'sent'" | Out-Null
    Start-Sleep -Milliseconds $wait
}
function Chrome-Cmd($json, [int]$wait = 500) {
    Eval $script:c "window.ipc.postMessage('$json'); 'sent'" | Out-Null
    Start-Sleep -Milliseconds $wait
}
# the bar under the toolbar's text, '' while it's hidden
function Notice { Eval $script:c "(() => { const b = document.getElementById('info'); return b && b.style.display === 'flex' ? b.querySelector('.t').textContent : ''; })()" }
# Presses a button of the bar, as a click does.
function Press($bar, $choice) { Chrome-Cmd ('{"cmd":"infobar","id":"' + $bar + '","choice":"' + $choice + '"}') 1500 }
# Clicks and keys a stuck page can't answer: the engine notices it's stuck by them.
function Poke($like, [int]$times = 3) {
    $t = @(Targets | Where-Object { $_.type -eq 'page' -and $_.url -like $like })[0]
    if (-not $t) { return }
    $ws = Open-Cdp $t
    foreach ($i in 1..$times) {
        Send-Only $ws 'Input.dispatchMouseEvent' @{ type = 'mousePressed'; x = 200; y = 200; button = 'left'; clickCount = 1 }
        Send-Only $ws 'Input.dispatchMouseEvent' @{ type = 'mouseReleased'; x = 200; y = 200; button = 'left'; clickCount = 1 }
        Send-Only $ws 'Input.dispatchKeyEvent' @{ type = 'keyDown'; key = 'a'; text = 'a' }
        Start-Sleep -Seconds 2
    }
    $ws.Dispose()
}
# Pelagics started again by one of these (the engine stopped), and any they started: ended, so none is left over.
function Stop-Restarted([int[]]$pids) {
    $name = Split-Path $Exe -Leaf
    $todo = [Collections.Generic.Queue[int]]::new(); foreach ($p in $pids) { $todo.Enqueue($p) }
    while ($todo.Count -gt 0) {
        $parent = $todo.Dequeue()
        foreach ($child in @(Get-CimInstance Win32_Process -Filter "Name='$name'" | Where-Object { $_.ParentProcessId -eq $parent })) {
            Stop-Process -Id $child.ProcessId -Force -Confirm:$false -ErrorAction SilentlyContinue
            $todo.Enqueue([int]$child.ProcessId)
        }
    }
}
function Read-Settings { Get-Content "$($script:work)\profile\settings.json" -Raw | ConvertFrom-Json }
function Read-Log { $p = "$($script:work)\profile\problems.log"; if (Test-Path $p) { Get-Content $p -Raw } else { '' } }
function Wait-Until([scriptblock]$cond, [int]$seconds = 5) {
    $deadline = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $deadline) {
        try { if (& $cond) { return $true } } catch { }
        Start-Sleep -Milliseconds 300
    }
    return $false
}
function Run-Phase($name, [scriptblock]$body) {
    if ($Only -and $name -notlike "*$Only*") { return }
    "--- $name"
    try { & $body } catch { Check "$name ran to the end" $false ($_.Exception.Message + ' @ line ' + $_.InvocationInfo.ScriptLineNumber) }
}
function Open-App($seed = @{}) {
    $t = Start-TestApp $Exe $Port @{} $seed
    $script:c = Open-Cdp $t.chrome
    return $t
}
# Sends a DevTools command without waiting for its answer (for one that ends or stops the page).
function Send-Only($ws, $method, $params) {
    $script:id++
    $msg = @{ id = $script:id; method = $method; params = $params } | ConvertTo-Json -Depth 10 -Compress
    $bytes = [Text.Encoding]::UTF8.GetBytes($msg)
    $ws.SendAsync([ArraySegment[byte]]::new($bytes), 'Text', $true, [Threading.CancellationToken]::None).Wait()
}
# Evaluates in a page over a new connection, giving up after $ms (a stuck or crashed page never answers).
function Probe([string]$like, [string]$js, [int]$ms = 3000) {
    try { $t = @(Targets | Where-Object { $_.type -eq 'page' -and $_.url -like $like })[0] } catch { return $null }
    if (-not $t) { return $null }
    $ws = New-Object System.Net.WebSockets.ClientWebSocket
    try {
        if (-not $ws.ConnectAsync([Uri]$t.webSocketDebuggerUrl, [Threading.CancellationToken]::None).Wait($ms)) { return $null }
        $script:id++; $my = $script:id
        $msg = @{ id = $my; method = 'Runtime.evaluate'; params = @{ expression = $js; returnByValue = $true; awaitPromise = $true } } | ConvertTo-Json -Depth 10 -Compress
        $bytes = [Text.Encoding]::UTF8.GetBytes($msg)
        $ws.SendAsync([ArraySegment[byte]]::new($bytes), 'Text', $true, [Threading.CancellationToken]::None).Wait()
        $buf = New-Object byte[] 1048576; $sb = New-Object Text.StringBuilder
        $deadline = (Get-Date).AddMilliseconds($ms)
        while ((Get-Date) -lt $deadline) {
            $task = $ws.ReceiveAsync([ArraySegment[byte]]::new($buf), [Threading.CancellationToken]::None)
            $left = [int][Math]::Max(1, ($deadline - (Get-Date)).TotalMilliseconds)
            if (-not $task.Wait($left)) { return $null }
            $r = $task.Result
            [void]$sb.Append([Text.Encoding]::UTF8.GetString($buf, 0, $r.Count))
            if ($r.EndOfMessage) {
                $o = $sb.ToString() | ConvertFrom-Json
                if ($o.id -eq $my) { return $o.result.result.value }
                [void]$sb.Clear()
            }
        }
        return $null
    } catch { return $null } finally { $ws.Dispose() }
}
# Opens an address in the tab in front and waits for its title.
function Go($url, $title, [int]$seconds = 15) {
    Chrome-Cmd ('{"cmd":"navigate","text":"' + $url + '"}') 800
    return (Wait-Until { (Probe "$url*" 'document.title') -eq $title } $seconds)
}
# How light the page is at a point of its screenshot (0 black .. 255 white).
function Lightness($like, [int]$x = 1000, [int]$y = 500) {
    $t = @(Targets | Where-Object { $_.type -eq 'page' -and $_.url -like $like })[0]
    if (-not $t) { return -1 }
    $ws = Open-Cdp $t
    try {
        $shot = Cdp $ws 'Page.captureScreenshot' @{ format = 'png' }
        $ms = New-Object IO.MemoryStream(, [Convert]::FromBase64String($shot.result.data))
        $bmp = [Drawing.Bitmap]::new($ms)
        try {
            $px = $bmp.GetPixel([Math]::Min($x, $bmp.Width - 1), [Math]::Min($y, $bmp.Height - 1))
            return [int](0.2126 * $px.R + 0.7152 * $px.G + 0.0722 * $px.B)
        } finally { $bmp.Dispose(); $ms.Dispose() }
    } finally { $ws.Dispose() }
}
function Engine-Main {
    @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" |
        Where-Object { $_.CommandLine -like "*$($script:work)*" -and $_.CommandLine -notlike '*--type=*' })
}
# The engine's processes of this test's profile whose command line is like $like.
function Engine-Of([string]$like) {
    @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" |
        Where-Object { $_.CommandLine -like "*$($script:work)*" -and $_.CommandLine -like $like })
}
# The slowest of ten answers from the toolbar, in milliseconds (the app's UI thread and the toolbar's process both
# have to be free).
function Toolbar-Ms {
    $worst = 0
    foreach ($i in 1..10) {
        $sw = [Diagnostics.Stopwatch]::StartNew(); $null = Eval $script:c '1'
        $worst = [Math]::Max($worst, [int]$sw.ElapsedMilliseconds); Start-Sleep -Milliseconds 100
    }
    $worst
}
# How much of the whole processor this test's Pelagic and its engine use over $seconds, in percent, as Windows counts
# it (its processor time totals can come out at less than half of what really ran: compare one figure with another).
function Cpu-Percent([int]$seconds = 6) {
    $sample = {
        $ids = @($script:app.Id) + @(Engine-Of '*' | ForEach-Object { [int]$_.ProcessId })
        $t = @{}
        foreach ($i in $ids) { $p = Get-Process -Id $i -ErrorAction SilentlyContinue; if ($p) { $t[$i] = $p.TotalProcessorTime.TotalSeconds } }
        $t
    }
    $a = & $sample; $t0 = Get-Date
    Start-Sleep -Seconds $seconds
    $b = & $sample; $wall = ((Get-Date) - $t0).TotalSeconds
    $used = 0.0
    foreach ($k in $b.Keys) { $used += $b[$k] - $(if ($a.ContainsKey($k)) { $a[$k] } else { 0 }) }
    [Math]::Round(100 * $used / ($wall * [Environment]::ProcessorCount), 1)
}
function Started-By([int]$parent) {
    $name = Split-Path $Exe -Leaf
    @(Get-CimInstance Win32_Process -Filter "Name='$name'" | Where-Object { $_.ParentProcessId -eq $parent })
}

# ---------------------------------------------------------------------------------------------------------- the web
function Page($title, $style, $body = '') {
    "<!doctype html><html><head><meta charset=`"utf-8`"><title>$title</title></head><body style=`"margin:0;$style`">" +
    "<h1>$title</h1><p>Text of the page.</p>$body<script>window.__born = Math.random();</script></body></html>"
}
# a picture blended into a light grey tile, the way Amazon shows products
$pic = "<div style=`"background:#eeeeee;width:320px;height:200px`"><img id=`"pic`" style=`"mix-blend-mode:multiply`" width=`"320`" height=`"200`" " +
       "src=`"data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='320' height='200'><rect width='320' height='200' fill='white'/><circle cx='160' cy='100' r='70' fill='red'/></svg>`"></div>"
$light = 'background:#ffffff;color:#000000'
# the busy page keeps this many of the processor's cores busy (a quarter of them: at least 2, at most 4)
$busyWorkers = [Math]::Max(2, [Math]::Min(4, [int]([Environment]::ProcessorCount / 4)))
$routes = @{
    '/a-light' = @{ type = 'text/html'; body = (Page 'Light A' $light $pic) }
    '/b-light' = @{ type = 'text/html'; body = (Page 'Light B' $light) }
    '/c-dark' = @{ type = 'text/html'; body = (Page 'Dark C' 'background:#111111;color:#eeeeee') }
    '/d-stuck' = @{ type = 'text/html'; body = (Page 'Stuck D' $light) }
    # a light frame from another site (its own process), on the left half
    '/e-framed' = @{ type = 'text/html'; body = (Page 'Framed E' $light "<iframe src=`"$other/b-light`" style=`"position:absolute;left:0;top:150px;width:600px;height:300px;border:0`"></iframe>") }
    '/f-busy' = @{ type = 'text/html'; body = (Page 'Busy F' $light "<script>for (let i = 0; i < $busyWorkers; i++) new Worker(URL.createObjectURL(new Blob(['for (;;) {}'])));</script>") }
}

try {
    $web = Start-WebServer $webPort $routes
    $web2 = Start-WebServer ($webPort + 1) $routes 'localhost'
    # (no extensions to take over from the Python Pelagic: only the built-in dark mode, added on the first start)
    $fresh = @{ 'settings.json' = '{}'; 'extensions\index.json' = '[]' }

    # --------------------------------------------------------------------------------------------------- dark mode
    Run-Phase 'dark mode drawn by the engine' {
        try {
            Open-App $fresh | Out-Null
            Check 'a light website opens' (Go "$base/a-light" 'Light A')
            Start-Sleep -Milliseconds 800
            $l = Lightness "$base/a-light*"
            Check 'it is drawn dark' ($l -ge 0 -and $l -lt 80) "lightness $l"
            Check 'a picture it blends into a light tile is drawn as it is' ((Probe "$base/a-light*" "getComputedStyle(document.getElementById('pic')).mixBlendMode") -eq 'normal')
            Check 'no colour-turning filter is put on the page' ((Probe "$base/a-light*" 'getComputedStyle(document.documentElement).filter') -eq 'none')
            $born = Probe "$base/a-light*" 'window.__born'

            Chrome-Cmd '{"cmd":"ext_dark_site","host":"127.0.0.1","on":false}' 1500
            $l = Lightness "$base/a-light*"
            Check 'switched off for the site, the page is light at once' ($l -gt 200) "lightness $l"
            Check '... without being loaded again' ((Probe "$base/a-light*" 'window.__born') -eq $born)
            Check '... and the picture blends again' ((Probe "$base/a-light*" "getComputedStyle(document.getElementById('pic')).mixBlendMode") -eq 'multiply')
            Check 'the switch is saved' (@((Read-Settings).darkmode_off_sites) -contains '127.0.0.1')
            Check 'another page of that site is light too' ((Go "$base/b-light" 'Light B') -and (Lightness "$base/b-light*") -gt 200)
            Check 'a page of another site is dark' ((Go "$other/b-light" 'Light B') -and (Lightness "$other/b-light*") -lt 80)
            Check 'back to the switched-off site: light again' ((Go "$base/a-light" 'Light A') -and (Lightness "$base/a-light*") -gt 200)

            Chrome-Cmd '{"cmd":"ext_dark_site","host":"127.0.0.1","on":true}' 1500
            $l = Lightness "$base/a-light*"
            Check 'switched back on, it is dark again' ($l -lt 80) "lightness $l"
            Check 'a page that is dark by itself stays dark' ((Go "$base/c-dark" 'Dark C') -and (Lightness "$base/c-dark*") -lt 80)

            # a frame from another site runs in a process of its own: it is drawn as its page is, all the same
            Check 'a page with a frame from another site opens' (Go "$base/e-framed" 'Framed E')
            Start-Sleep -Milliseconds 1500
            $dpr = [double](Probe "$base/e-framed*" 'devicePixelRatio')
            $fx = [int](300 * $dpr); $fy = [int](300 * $dpr)
            $l = Lightness "$base/e-framed*" $fx $fy
            Check 'the frame from another site is drawn dark too' ($l -ge 0 -and $l -lt 80) "lightness $l"
            Chrome-Cmd '{"cmd":"ext_dark_site","host":"127.0.0.1","on":false}' 1500
            $l = Lightness "$base/e-framed*" $fx $fy
            Check '... and light with its page when dark mode is switched off for the site' ($l -gt 200) "lightness $l"
            Chrome-Cmd '{"cmd":"ext_dark_site","host":"127.0.0.1","on":true}' 1500
            $l = Lightness "$base/e-framed*" $fx $fy
            Check '... and dark again with it' ($l -ge 0 -and $l -lt 80) "lightness $l"
            Probe "$base/e-framed*" "(() => { const f = document.createElement('iframe'); f.src = '$other/b-light?later'; f.style.cssText = 'position:absolute;left:650px;top:150px;width:500px;height:300px;border:0'; document.body.appendChild(f); return 1; })()" | Out-Null
            Start-Sleep -Milliseconds 2500
            $l = Lightness "$base/e-framed*" ([int](900 * $dpr)) $fy
            Check 'a frame from another site added later is dark too' ($l -ge 0 -and $l -lt 80) "lightness $l"

            $id = @((Get-Content "$($script:work)\profile\extensions\index.json" -Raw | ConvertFrom-Json) | Where-Object { $_.source -eq 'pelagic:darkmode' })[0].id
            Check 'a light page again' (Go "$base/a-light" 'Light A')
            $born = Probe "$base/a-light*" 'window.__born'
            Chrome-Cmd ('{"cmd":"ext_toggle","id":"' + $id + '","on":false}') 1500
            $l = Lightness "$base/a-light*"
            Check 'dark mode turned off: the page is light' ($l -gt 200) "lightness $l"
            Check '... without being loaded again' ((Probe "$base/a-light*" 'window.__born') -eq $born)
            Chrome-Cmd ('{"cmd":"ext_toggle","id":"' + $id + '","on":true}') 1500
            $l = Lightness "$base/a-light*"
            Check 'and on again: dark' ($l -lt 80) "lightness $l"
            # Pelagic's own pages (the start page) are drawn as they are, dark mode on or off
            Say 'new_tab' 2500
            $on = Lightness 'http://pelagic.localhost/start*' 600 400
            Chrome-Cmd ('{"cmd":"ext_toggle","id":"' + $id + '","on":false}') 1500
            $off = Lightness 'http://pelagic.localhost/start*' 600 400
            Check "Pelagic's own pages aren't darkened by it" ($on -ge 0 -and [Math]::Abs($on - $off) -lt 15) "on $on, off $off"
        } finally { Stop-TestApp }
    }

    # ------------------------------------------------------------------------------------------- a page's process ends
    Run-Phase 'a crashed page loads again' {
        try {
            Open-App $fresh | Out-Null
            Check 'a page opens' (Go "$base/a-light" 'Light A')
            Probe "$base/a-light*" 'window.__mark = 42' | Out-Null
            $ws = Open-Cdp @(Targets | Where-Object { $_.type -eq 'page' -and $_.url -like "$base/a-light*" })[0]
            Send-Only $ws 'Page.crash' @{}
            Start-Sleep -Seconds 2
            Check 'its process crashing, the page on screen loads again by itself' (Wait-Until {
                (Probe "$base/a-light*" 'document.title') -eq 'Light A' -and (Probe "$base/a-light*" 'typeof window.__mark') -eq 'undefined' } 20)
            $log = Read-Log
            Check 'problems.log says so, with the site' ($log -like "*A page's process ended*(tab on 127.0.0.1)*") $log
            Check 'it starts with the versions' ($log -like '*Pelagic: Project Manta * started (web engine: Microsoft Edge WebView2 *') $log

            $ws = Open-Cdp @(Targets | Where-Object { $_.type -eq 'page' -and $_.url -like "$base/a-light*" })[0]
            Send-Only $ws 'Page.crash' @{}
            Check 'crashing again right away: a bar says so instead' (Wait-Until { (Notice) -like '*stopped working again*' } 15) (Notice)
            Chrome-Cmd '{"cmd":"infobar","id":"page_crashed","choice":"reload"}' 1500
            Check 'its Reload button brings the page back' (Wait-Until { (Probe "$base/a-light*" 'document.title') -eq 'Light A' } 20)

            # a tab in the background, on another site (so in a process of its own)
            Say 'new_tab' 1200
            Check 'a second tab opens' (Go "$other/b-light" 'Light B')
            Say 'prev_tab' 1500
            $ws = Open-Cdp @(Targets | Where-Object { $_.type -eq 'page' -and $_.url -like "$other/b-light*" })[0]
            Send-Only $ws 'Page.crash' @{}
            Check 'a crashed tab in the background is put to sleep' (Wait-Until {
                (Eval $script:c "state.tabs.filter(t => t.url.indexOf('/b-light') >= 0 && t.asleep).length") -eq 1 } 15)
            Check 'the tab on screen is left alone' ((Probe "$base/a-light*" 'document.title') -eq 'Light A')
            Say 'next_tab' 1500
            Check '... and it loads again when opened' (Wait-Until { (Probe "$other/b-light*" 'document.title') -eq 'Light B' } 20)
        } finally { Stop-TestApp }
    }

    # -------------------------------------------------------------------------------------------- a page gets stuck
    Run-Phase 'a stuck page' {
        try {
            Open-App $fresh | Out-Null
            Check 'a page opens' (Go "$base/d-stuck" 'Stuck D')
            # busy for a while, then free again: the question goes by itself
            Probe "$base/d-stuck*" 'setTimeout(() => { const end = Date.now() + 45000; while (Date.now() < end) {} }, 300); 1' | Out-Null
            Start-Sleep -Seconds 1
            Poke "$base/d-stuck*"
            Check "a stuck page: a bar says it isn't responding" (Wait-Until { (Notice) -like "*isn't responding*" } 35) (Notice)
            Check 'problems.log says so' ((Read-Log) -like "*A page's process stopped responding (tab on 127.0.0.1)*") (Read-Log)
            Check 'the bar goes by itself when the page answers again' (Wait-Until { (Notice) -eq '' } 50) (Notice)
            Check '... which problems.log says too' ((Read-Log) -like '*responding again*') (Read-Log)

            # stuck for good: Wait, then Reload
            Probe "$base/d-stuck*" 'setTimeout(() => { for (;;) {} }, 300); 1' | Out-Null
            Start-Sleep -Seconds 1
            Poke "$base/d-stuck*"
            Check 'stuck again: asked again' (Wait-Until { (Notice) -like "*isn't responding*" } 40) (Notice)
            # the question is about that tab: it goes with it, and comes back with it (the engine says it only once)
            Say 'new_tab' 1500
            Check 'another tab in front: the bar goes' ((Notice) -eq '') (Notice)
            Say 'prev_tab' 1500
            Check 'back to the stuck tab: asked again' ((Notice) -like "*isn't responding*") (Notice)
            Press 'page_hung' 'wait'
            Poke "$base/d-stuck*" 4
            Check "after Wait it isn't asked again right away" ((Notice) -eq '') (Notice)
            Poke "$base/d-stuck*" 12
            Check '... but is once a while has gone by' (Wait-Until { (Notice) -like "*isn't responding*" } 40) (Notice)
            Press 'page_hung' 'reload'
            Check 'Reload ends the stuck process and the page loads again' (Wait-Until {
                (Probe "$base/d-stuck*" '1 + 1') -eq 2 -and (Probe "$base/d-stuck*" 'document.title') -eq 'Stuck D' } 30)
            Check '... and the bar is gone' ((Notice) -eq '') (Notice)
            Check 'problems.log has the ended process' ((Read-Log) -like "*A page's process ended*") (Read-Log)
        } finally { Stop-TestApp }
    }

    # ------------------------------------------------------------------------------------ the network process ends
    # (the engine starts it again by itself, as long as it can: it couldn't when only its main process was put in the
    # processor cap's job, after its network process had started)
    Run-Phase 'the network process ending' {
        try {
            Open-App $fresh | Out-Null
            Check 'a page opens' (Go "$base/a-light" 'Light A')
            Say 'new_tab' 1200
            Check 'a second one opens' (Go "$other/b-light" 'Light B')
            $net = @(Engine-Of '*network.mojom.NetworkService*')
            Check "the engine's network process is found" ($net.Count -eq 1) ($net.Count)
            if ($net.Count -ge 1) { Stop-Process -Id $net[0].ProcessId -Force -Confirm:$false }
            Start-Sleep -Seconds 2
            Check 'the engine starts a new one' (Wait-Until { @(Engine-Of '*network.mojom.NetworkService*').Count -eq 1 } 15) (@(Engine-Of '*network.mojom.NetworkService*').Count)
            Check 'pages load again' (Go "$base/c-dark" 'Dark C' 20)
            Check '... and the page left open in the other tab fetches again' ((Probe "$base/a-light*" "fetch('/b-light').then(r => r.status)" 8000) -eq 200)
            $log = Read-Log
            Check 'problems.log has it once (not once for every tab), without a site' (@([regex]::Matches($log, 'Network Service')).Count -eq 1 -and $log -notlike '*Network Service*(tab on*') $log
            Check 'no bar for it (nothing for the user to do)' ((Notice) -eq '') (Notice)
            Check 'the app is still running' (-not $script:app.HasExited)
        } finally { Stop-TestApp }
    }

    # ------------------------------------------------------------------------------------------ the processor cap
    Run-Phase 'the processor cap' {
        # a cap of about 40 % of what the busy page takes with none
        $cap = [int][Math]::Min(50, [Math]::Max(5, [Math]::Round(0.4 * 100 * $busyWorkers / [Environment]::ProcessorCount)))
        $free = 0; $freeMs = 0
        try {
            Open-App $fresh | Out-Null
            Check 'a busy page opens with no cap' (Go "$base/f-busy" 'Busy F')
            Start-Sleep -Seconds 2
            $free = Cpu-Percent
            $freeMs = Toolbar-Ms
        } finally { Stop-TestApp }
        try {
            $capped = $fresh.Clone(); $capped['settings.json'] = "{`"limit_cpu_on`": true, `"limit_cpu_percent`": $cap}"
            Open-App $capped | Out-Null
            Check "the same page with a $cap % cap" (Go "$base/f-busy" 'Busy F')
            Start-Sleep -Seconds 2
            $used = Cpu-Percent
            Check '... Pelagic and its engine use much less: the cap holds them' ($free -gt 2 -and $used -le 0.6 * $free) "$used % of the processor, $free % with no cap"
            $ms = Toolbar-Ms
            Check '... and the toolbar still answers' ($ms -lt 2000) "slowest of ten answers: $ms ms, $freeMs ms with no cap"
        } finally { Stop-TestApp }
    }

    # ------------------------------------------------------------------------------------------ the engine itself ends
    Run-Phase 'the engine stopping' {
        $first = 0; $second = 0
        try {
            Open-App $fresh | Out-Null
            Check 'a page opens' (Go "$base/a-light" 'Light A')
            Say 'new_tab' 1200
            Check 'a second one opens' (Go "$other/b-light" 'Light B')
            Start-Sleep -Seconds 3   # (the open tabs are saved every 2 seconds)
            $first = $script:app.Id
            $main = @(Engine-Main)   # (@(): a function hands a single result over as itself, not as a list)
            Check "the engine's main process is found" ($main.Count -eq 1) ($main.Count)
            Stop-Process -Id $main[0].ProcessId -Force -Confirm:$false
            Check 'Pelagic closes when its engine has ended' ($script:app.WaitForExit(30000))
            $next = $null
            Wait-Until { $script:next = @(Started-By $first)[0]; $null -ne $script:next } 15 | Out-Null
            $next = $script:next
            Check '... and starts again by itself' ($null -ne $next)
            if ($next) { $script:app = Get-Process -Id $next.ProcessId }
            $chrome = $null
            Wait-Until { $script:t = @(Targets | Where-Object { $_.type -eq 'page' -and $_.title -ceq 'Pelagic: Project Manta' -and $_.url -notlike 'http://pelagic.localhost/*' })[0]; $null -ne $script:t } 60 | Out-Null
            $chrome = $script:t
            Check 'the new one comes up' ($null -ne $chrome)
            $script:c = Open-Cdp $chrome
            Check 'its tabs are back' (Wait-Until { (Eval $script:c "state.tabs.map(t => t.url).join(' ')") -like '*a-light* *b-light*' } 20) (Eval $script:c "state.tabs.map(t => t.url).join(' ')")
            Check 'it says why it started again' (Wait-Until { (Notice) -like '*web engine stopped working, so Pelagic started again*' } 10) (Notice)
            $log = Read-Log
            Check "problems.log has the engine's end and the restart" ($log -like "*The web engine's main process ended*" -and $log -like '*starting again*') $log

            # again right after: it doesn't start over and over
            $second = $script:app.Id
            Start-Sleep -Seconds 3
            $main = @(Engine-Main)
            Check "the new engine's main process is found" ($main.Count -eq 1) ($main.Count)
            if ($main.Count -ge 1) { Stop-Process -Id $main[0].ProcessId -Force -Confirm:$false }
            Check 'the engine ending again right after: Pelagic closes' ($script:app.WaitForExit(30000))
            Start-Sleep -Seconds 5
            Check '... and stays closed' ((Started-By $second).Count -eq 0)
            Check 'problems.log says so' ((Read-Log) -like '*Pelagic closed, because its web engine stopped*') (Read-Log)
            Check 'the tabs are kept for next time' ((@((Read-Settings).session) -join ' ') -like "*a-light* *b-light*") ((Read-Settings).session -join ' ')
        } finally {
            Stop-Restarted @($first, $second | Where-Object { $_ })
            Stop-TestApp
        }
    }
} finally {
    Stop-WebServer $web
    Stop-WebServer $web2
}
"crash-check failures: $($script:fails)"
