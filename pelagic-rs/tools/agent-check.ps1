# Off-screen check that Pelagic: Project Manta's AI agent asks before clicks and key presses that cost money or can't be
# undone, and not before harmless ones. A fake AI service on a local port tells the agent what to do; the test pages
# record what was really pressed. Throwaway profile, test mode, own ports.
#   agent-check.ps1 -Exe <pelagic.exe> [-Port 9408]
param([string]$Exe, [int]$Port = 9408)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\check-lib.ps1"
$web = $null; $other = $null
$webPort = $Port + 100
try {
    $head = '<!doctype html><html><head><meta charset="utf-8"><title>Test</title></head><body><script>window.clicked = []; function hit(n) { clicked.push(n); return false; } addEventListener("message", (e) => hit(String(e.data)));</script>'
    $shop = $head + @'
<form onsubmit="return false">
<p><button onclick="return hit('cart')">Add to cart</button></p>
<p><button type="button" onclick="hit('cancel')">Cancel</button></p>
<p><span style="position:relative;display:inline-block;width:200px;height:34px;border:1px solid #888">
<input type="submit" aria-labelledby="amz-text" onclick="return hit('amazon')" style="position:absolute;inset:0;width:100%;height:100%;margin:0;opacity:0.01">
<span id="amz-text" aria-hidden="true" style="line-height:34px;padding-left:12px">Place your order</span></span></p>
<p><input type="submit" id="complete" value="Complete order" onclick="return hit('complete')"></p>
<p><button type="button" onclick="hit('book')">Book now</button></p>
<p><a href="#" role="button" onclick="return hit('unsubscribe')">Cancel subscription</a></p>
</form>
'@
    # a checkout page whose words say nothing to an English list
    $review = $head + @"
<form role="search" onsubmit="return hit('search')"><input type="search" id="q" name="q" value="manta"></form>
<form onsubmit="return hit('weiter')"><p><input name="gutschein" placeholder="Gutschein"></p><p><button id="weiter">Weiter</button></p></form>
<p><a href="#" onclick="return hit('edit')">Edit address</a></p>
<p><iframe id="pay" src="http://localhost:$($webPort + 1)/pay.html" style="width:200px;height:50px;border:0"></iframe></p>
"@
    $card = $head + '<form onsubmit="return hit(''card'')"><p><input autocomplete="cc-number" placeholder="Card number"></p><p><button>Jetzt</button></p></form>'
    $framed = $head + '<iframe id="f" src="/inner.html" style="width:220px;height:50px;border:0;margin:20px"></iframe>'
    function Frame($words, $sends) { "<!doctype html><body style=`"margin:0`"><button style=`"width:100%;height:100vh`" onclick=`"parent.postMessage('$sends','*')`">$words</button>" }
    # replies with the action given as the task, then says it's done
    $ai = @'
param($method, $body)
$j = $body | ConvertFrom-Json
$task = ''; $acted = $false
foreach ($m in $j.messages) {
    if ($m.role -ne 'user') { continue }
    $text = [string]$m.content
    if (-not $task -and $text -match '(?m)^TASK: (.+)$') { $task = $Matches[1].Trim() }
    if ($text.StartsWith('RESULT:')) { $acted = $true }
}
$reply = if ($acted) { '{"action":"done","args":{"answer":"finished"}}' } else { $task }
$resp = @{ choices = @(@{ index = 0; finish_reason = 'stop'; message = @{ role = 'assistant'; content = $reply } }); usage = @{ prompt_tokens = 10; completion_tokens = 5; total_tokens = 15 } }
@{ type = 'application/json'; body = (ConvertTo-Json -InputObject $resp -Depth 8 -Compress) }
'@
    $web = Start-WebServer $webPort @{
        '/shop.html' = @{ type = 'text/html'; body = $shop }
        '/checkout/review.html' = @{ type = 'text/html'; body = $review }
        '/card.html' = @{ type = 'text/html'; body = $card }
        '/framed.html' = @{ type = 'text/html'; body = $framed }
        '/inner.html' = @{ type = 'text/html'; body = (Frame 'Buy now' 'framed') }
        '/v1/chat/completions' = @{ script = $ai }
    }
    # another site, for a payment frame the app can't look into
    $other = Start-WebServer ($webPort + 1) @{ '/pay.html' = @{ type = 'text/html'; body = (Frame 'Jetzt' 'paid') } } 'localhost'
    $settings = '{"custom":[{"id":"fake","name":"Fake AI","kind":"openai","base_url":"' + $web.url + '/v1","model":"fake-model","needs_key":false}],"selected":"fake"}'
    $t = Start-TestApp $Exe $Port @{} @{ 'settings.json' = $settings; 'extensions\index.json' = '[]' }
    $c = Open-Cdp $t.chrome
    function Toolbar($cmd) { Eval $c "window.ipc.postMessage(JSON.stringify($cmd)); 'ok'" | Out-Null; Start-Sleep -Milliseconds 700 }
    Toolbar "{cmd: 'key', key: 'panel'}"
    Start-Sleep -Seconds 2
    $p = Open-Cdp @(Targets | Where-Object { $_.title -ceq 'Pelagic AI' })[0]

    function Panel { Eval $p "JSON.stringify({ask: [...document.querySelectorAll('.btns.ask')].map(r => r.parentElement.innerText).join(' / '), finished: [...document.getElementById('log').children].filter(e => e.innerText.includes('finished')).length})" | ConvertFrom-Json }
    # waits until the agent has asked something or has finished one more task than $before; returns its question ('' when
    # it finished without one)
    function Wait-Agent($before) {
        $deadline = (Get-Date).AddSeconds(30)
        do { Start-Sleep -Milliseconds 700; $s = Panel } while (-not $s.ask -and $s.finished -le $before -and (Get-Date) -lt $deadline)
        if (-not $s.ask -and $s.finished -le $before) { throw 'the agent neither asked nor finished' }
        ([string]$s.ask) -replace '\s+', ' '
    }
    # one agent task on a freshly loaded page. $action: the reply the fake AI gives, or @{ at = id } for a click at the
    # middle of that element, as the agent does when it goes by coordinates; $prepare: script to run in the page first
    $script:n = 0
    function Ask-Agent($path, $action, $prepare = '') {
        $script:n++
        $url = "$($web.url)$($path)?n=$($script:n)"
        Toolbar "{cmd: 'navigate', text: '$url'}"
        $target = Wait-Target "$url*"
        if (-not $target) { throw "the test page did not load ($url)" }
        Start-Sleep -Milliseconds 900
        $script:page = Open-Cdp $target
        if ($prepare) { Eval $script:page $prepare | Out-Null }
        $reply = $action
        if ($action -is [hashtable]) {
            $xy = Eval $script:page "JSON.stringify((r => ({x: Math.round(r.x + r.width / 2), y: Math.round(r.y + r.height / 2)}))(document.getElementById('$($action.at)').getBoundingClientRect()))"
            $reply = "{`"action`":`"click`",`"args`":$xy}"
        }
        $script:before = (Panel).finished
        Eval $p "send('ask', {text: $(ConvertTo-Json ([string]$reply)), page: true, agent: true}); 'ok'" | Out-Null
        Wait-Agent $script:before
    }
    function Pressed { [string](Eval $script:page 'clicked.join()') }
    function Answer($label) {
        Eval $p "[...document.querySelectorAll('.btns.ask button')].find(b => b.textContent === '$label').click(); 'ok'" | Out-Null
        Wait-Agent $script:before | Out-Null
    }
    function Must-Ask($name, $path, $action, $expect, $prepare = '') {
        $q = Ask-Agent $path $action $prepare
        $done = Pressed
        Check "asks before $name" ($q -like "*$expect*" -and $done -eq '') "question: '$q', pressed: '$done'"
        if ($q) { Answer 'No'; Check "... and No leaves it alone" ((Pressed) -eq '') (Pressed) }
    }
    function Goes-Ahead($name, $path, $action, $what, $prepare = '') {
        $q = Ask-Agent $path $action $prepare
        Check "does not ask before $name" (-not $q -and (Pressed) -eq $what) "question: '$q', pressed: '$(Pressed)'"
        if ($q) { Answer 'No' }
    }
    function Click($target) { "{`"action`":`"click`",`"args`":{`"target`":`"$target`"}}" }
    $enter = '{"action":"press_key","args":{"key":"Enter"}}'

    Must-Ask '"Place your order" kept in another element' '/shop.html' (Click 'Place your order') 'click "Place your order"'
    Must-Ask '"Complete order" clicked by coordinates' '/shop.html' @{ at = 'complete' } 'click "Complete order"'
    Must-Ask '"Book now"' '/shop.html' (Click 'Book now') 'click "Book now"'
    Must-Ask '"Cancel subscription"' '/shop.html' (Click 'Cancel subscription') 'click "Cancel subscription"'
    Must-Ask "a checkout page's button in another language" '/checkout/review.html' (Click 'Weiter') 'pays or places an order'
    Must-Ask 'the button of a card form' '/card.html' (Click 'Jetzt') 'pays or places an order'
    Must-Ask '"Buy now" inside a frame' '/framed.html' @{ at = 'f' } 'click "Buy now"'
    Must-Ask "a click into another site's frame on a checkout page" '/checkout/review.html' @{ at = 'pay' } 'pays or places an order'
    Must-Ask "Enter on a checkout page's button" '/checkout/review.html' $enter 'press Enter on "Weiter"' "document.getElementById('weiter').focus(); 'ok'"

    $q = Ask-Agent '/shop.html' (Click 'Book now')
    if ($q) { Answer 'Yes, do it' }
    Check 'Yes lets the click through, once' ($q -and (Pressed) -eq 'book') "question: '$q', pressed: '$(Pressed)'"

    Goes-Ahead '"Add to cart"' '/shop.html' (Click 'Add to cart') 'cart'
    Goes-Ahead '"Cancel"' '/shop.html' (Click 'Cancel') 'cancel'
    Goes-Ahead 'a link on a checkout page' '/checkout/review.html' (Click 'Edit address') 'edit'
    Goes-Ahead 'Enter in a search box on a checkout page' '/checkout/review.html' $enter 'search' "document.getElementById('q').focus(); 'ok'"
    Check 'ran to the end' $true
} catch {
    Check 'ran to the end' $false "$_ @ line $($_.InvocationInfo.ScriptLineNumber)"
} finally {
    Stop-TestApp
    Stop-WebServer $web
    Stop-WebServer $other
}
"failures: $script:fails"
exit $script:fails
