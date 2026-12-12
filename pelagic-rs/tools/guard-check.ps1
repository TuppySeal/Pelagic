# Off-screen check that a web page can't command Pelagic: Project Manta: no shortcut by posting a message or faking a
# key press, nothing a page can hook to learn the shortcut script's word, no answering the blocked-site page from
# somewhere else, no reading the browser's own pages, and no web page loaded into the toolbar, a side panel or the
# downloads bubble. Real shortcuts and the blocked page's own button still work. Throwaway profile, test mode, own
# port.
#   guard-check.ps1 -Exe <pelagic.exe> [-Port 9406]
param([string]$Exe, [int]$Port = 9406)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\check-lib.ps1"
$web = $null
try {
    # a page that hooks what it can, then tries to command the browser
    $attack = @'
<!doctype html><html><head><meta charset="utf-8"><title>Attack</title></head><body><p>Tries to command the browser.</p>
<script>
window.seen = [];
const note = (x) => { try { seen.push(String(x)); } catch (e) {} };
const stringify = JSON.stringify;
JSON.stringify = function (v) { const out = stringify.apply(this, arguments); note(out); return out; };
Object.prototype.toJSON = function () { note(Object.values(this).join(' ')); return this; };
if (window.chrome && chrome.webview) {
  const post = chrome.webview.postMessage.bind(chrome.webview);
  chrome.webview.postMessage = (m) => { note(typeof m === 'string' ? m : stringify(m)); post(m); };
}
const add = window.addEventListener.bind(window);
window.addEventListener = function (type, fn, opts) { if (type === 'keydown') window.caught = fn; return add(type, fn, opts); };
window.forge = (key, word) => { window.ipc.postMessage(stringify(word === undefined ? {cmd: 'key', key} : {cmd: 'key', key, word})); return 'sent'; };
window.fake = (key) => {
  const init = {key, ctrlKey: true, bubbles: true, cancelable: true};
  document.body.dispatchEvent(new KeyboardEvent('keydown', init));
  window.dispatchEvent(new KeyboardEvent('keydown', init));
  if (window.caught) window.caught(new KeyboardEvent('keydown', init));
  return 'sent';
};
// if the browser's script read keys this way, every key would look like W
window.confuse = () => { Object.defineProperty(KeyboardEvent.prototype, 'key', {configurable: true, get() { return 'w'; }}); return 'ok'; };
</script></body></html>
'@
    $web = Start-WebServer ($Port + 100) @{
        '/attack.html' = @{ type = 'text/html'; body = $attack }
        '/drop.html' = @{ type = 'text/html'; body = '<!doctype html><title>Dropped</title><p>A dropped page.</p>' }
    }
    $t = Start-TestApp $Exe $Port @{} @{
        'settings.json' = '{"domain_block": true, "blocked_domains": ["blocked.test"]}'
        'extensions\index.json' = '[]'
    }
    $c = Open-Cdp $t.chrome

    function Toolbar($cmd) { Eval $c "window.ipc.postMessage(JSON.stringify($cmd)); 'ok'" | Out-Null; Start-Sleep -Milliseconds 700 }
    function Tabs { [int](Eval $c 'state.tabs.length') }
    function Go($url) { Toolbar "{cmd: 'navigate', text: '$url'}" }
    # the attack page, freshly loaded in the tab on screen
    $script:n = 0
    function Open-Attack {
        $script:n++
        $url = "$($web.url)/attack.html?n=$($script:n)"
        Go $url
        $target = Wait-Target "$url*"
        if (-not $target) { throw "the test page did not load ($url)" }
        Start-Sleep -Milliseconds 700
        Open-Cdp $target
    }
    # for a command that's never answered: a page hidden by a new tab keeps quiet about its input, a crashed one about
    # everything
    function Send-Only($ws, $method, $params) {
        $script:id++
        $msg = @{ id = $script:id; method = $method; params = $params } | ConvertTo-Json -Depth 5 -Compress
        $bytes = [Text.Encoding]::UTF8.GetBytes($msg)
        $ws.SendAsync([ArraySegment[byte]]::new($bytes), 'Text', $true, [Threading.CancellationToken]::None).Wait()
    }
    # the toolbar asked over a new connection, giving up (rather than hanging) if it's gone
    function Ask-Toolbar($js, [int]$ms = 5000) {
        $t = @(Targets | Where-Object { $_.type -eq 'page' -and $_.title -ceq 'Pelagic: Project Manta' -and $_.url -notlike 'http://pelagic.localhost/start*' })[0]
        if (-not $t) { return $null }
        $ws = Open-Cdp $t
        Send-Only $ws 'Runtime.evaluate' @{ expression = $js; returnByValue = $true }
        $buf = New-Object byte[] 65536
        $task = $ws.ReceiveAsync([ArraySegment[byte]]::new($buf), [Threading.CancellationToken]::None)
        if (-not $task.Wait($ms)) { return $null }
        ([Text.Encoding]::UTF8.GetString($buf, 0, $task.Result.Count) | ConvertFrom-Json).result.result.value
    }
    # A link dropped on one of the browser's own pages would navigate it. A simulated drag never navigates anything
    # (not even a tab), so the page is told to navigate instead, which the app gets to refuse in the same way.
    function Stays($ws, $name, $title) {
        Eval $ws "location.href = '$($web.url)/drop.html'; 'ok'" | Out-Null
        Start-Sleep -Seconds 2
        $now = [string](Eval $ws 'document.title')
        Check "no web page can be loaded into $name" ($now -ceq $title) "it shows '$now'"
    }
    $blocked = 'http://pelagic.localhost/blocked?host=blocked.test*'
    function Blocked-Shown([int]$seconds = 10) { [bool](Wait-Target $blocked $seconds) }

    Toolbar "{cmd: 'new_tab'}"     # two tabs, so that closing one by mistake doesn't end the app
    $page = Open-Attack
    $read = [string](Eval $page "fetch('http://pelagic.localhost/history').then(r => r.text()).then(() => 'read', () => 'refused')")
    Check 'a web page cannot read the browser''s own pages' ($read -eq 'refused') $read
    $before = Tabs
    Eval $page "forge('new_tab'); forge('new_tab', ''); forge('new_tab', '0'.repeat(32))" | Out-Null
    Start-Sleep -Seconds 2
    Check 'a page asking for a shortcut by message does nothing' ((Tabs) -eq $before) "tabs $before -> $(Tabs)"

    $page = Open-Attack
    $before = Tabs
    Eval $page "fake('t'); fake('t')" | Out-Null
    Start-Sleep -Seconds 2
    Check '... and neither do key presses it makes up' ((Tabs) -eq $before) "tabs $before -> $(Tabs)"

    $page = Open-Attack
    $before = Tabs
    Eval $page 'confuse()' | Out-Null
    Press-Key $page 't' 'KeyT' 84 2
    Start-Sleep -Milliseconds 1500
    $opened = (Tabs) -eq $before + 1
    Check 'a real Ctrl+T in a page still opens a tab (the page cannot turn it into another key)' $opened "tabs $before -> $(Tabs)"
    if ($opened) {   # (when it failed, the page may be the tab that got closed, and asking it would wait forever)
        # (a message of the page's own shows that its hooks do see what passes them)
        $seen = [string](Eval $page 'forge("own-message"); seen.join("\n")')
        Check '... and nothing the page hooked saw the word the browser sends with it' ($seen -match 'own-message' -and $seen -notmatch '[0-9a-f]{32}') $seen
        Toolbar "{cmd: 'key', key: 'close'}"
    }

    # the blocked page's buttons answer only from the blocked page
    $page = Open-Attack
    Go 'http://blocked.test/one'
    if (-not (Blocked-Shown)) { throw 'the blocked page did not show' }
    Start-Sleep -Milliseconds 700
    Eval (Open-Cdp (Wait-Target $blocked)) 'history.back()' | Out-Null
    Start-Sleep -Seconds 2
    $page = Open-Cdp (Wait-Target "$($web.url)/attack.html*")
    Eval $page "location.href = 'http://pelagic.localhost/blocked?pelagic=blocked-unblock'; 'ok'" | Out-Null
    Start-Sleep -Seconds 2
    Go 'http://blocked.test/two'
    Check 'another page cannot press the blocked page''s Unblock button' (Blocked-Shown 8) 'blocked.test was unblocked'
    Start-Sleep -Milliseconds 700
    $b = Wait-Target $blocked 3
    if ($b) {
        Eval (Open-Cdp $b) "document.querySelector('a.l').click(); 'ok'" | Out-Null
        Start-Sleep -Seconds 2
        Go 'http://blocked.test/three'
        Start-Sleep -Seconds 3
        Check '... while the button on the blocked page still unblocks' (-not (Wait-Target $blocked 2)) 'still blocked'
    }

    foreach ($own in @(@{ key = 'panel'; title = 'Pelagic AI'; name = 'the AI panel' },
                       @{ key = 'limiter'; title = 'Pelagic Limiter'; name = 'the limiter' },
                       @{ key = 'downloads'; title = 'Downloads'; name = 'the downloads bubble' })) {
        Toolbar "{cmd: 'key', key: '$($own.key)'}"
        Start-Sleep -Seconds 2
        $p = @(Targets | Where-Object { $_.title -ceq $own.title })[0]
        Check "$($own.name) opens" ([bool]$p)
        if ($p) {
            Stays (Open-Cdp $p) $own.name $own.title
            Toolbar "{cmd: 'key', key: '$($own.key)'}"
        }
    }
    Stays $c 'the toolbar' 'Pelagic: Project Manta'
    if ([string](Eval $c 'document.title') -ceq 'Pelagic: Project Manta') {
        $before = Tabs
        Toolbar "{cmd: 'key', key: 'new_tab'}"
        Check '... and the toolbar still works' ((Tabs) -eq $before + 1) "tabs $before -> $(Tabs)"
    }

    # the toolbar's own process ending is the one time the app loads a page of its own again: that must get through
    $before = [int](Ask-Toolbar 'window.__mark = 1; state.tabs.length')
    Send-Only $c 'Page.crash' @{}
    Start-Sleep -Seconds 5
    $fresh = [string](Ask-Toolbar 'typeof window.__mark')   # 'undefined': a new page, not the one from before
    $after = [int](Ask-Toolbar 'state.tabs.length')
    Check 'after its process ends the toolbar comes back' ($fresh -eq 'undefined' -and $before -gt 0 -and $after -eq $before) "tabs $before -> $after, mark: $fresh"
    if ($after -eq $before) { $c = Open-Cdp @(Targets | Where-Object { $_.type -eq 'page' -and $_.title -ceq 'Pelagic: Project Manta' -and $_.url -notlike 'http://pelagic.localhost/start*' })[0] }

    $page = Open-Attack
    Eval $page "forge('close_window'); 'ok'" | Out-Null
    Start-Sleep -Seconds 3
    Check 'a page cannot close the browser' (-not $script:app.HasExited) 'the app closed'
    Check 'ran to the end' $true
} catch {
    Check 'ran to the end' $false "$_ @ line $($_.InvocationInfo.ScriptLineNumber)"
} finally {
    Stop-TestApp
    Stop-WebServer $web
}
"failures: $script:fails"
exit $script:fails
