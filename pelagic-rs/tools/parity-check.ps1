# Off-screen check of what Pelagic: Project Manta took over from the Python Pelagic: reading list, reader mode, summarize,
# translate, token usage, pinned tabs and the tab menu, mute, session restore, the private window and Delete browsing data.
# It runs a built app in throwaway profiles (test mode, own port) against a tiny local web server that also plays an
# OpenAI-compatible AI service, so no real service, key or profile is touched.
#   parity-check.ps1 -Exe <pelagic.exe> [-Port 9402] [-Only <part of a phase name>]
param([string]$Exe, [int]$Port = 9402, [string]$Only = '')
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\check-lib.ps1"
$webPort = $Port + 100
$base = "http://127.0.0.1:$webPort"
$web = $null
$script:c = $null

# ---------------------------------------------------------------------------------------------------------- helpers
function Page($title, $body = '') {
    "<!doctype html><html><head><meta charset=`"utf-8`"><title>$title</title></head><body><h1>$title</h1>$body</body></html>"
}
function Say($key, [int]$wait = 700) {
    Eval $script:c "window.ipc.postMessage(JSON.stringify({cmd: 'key', key: '$key'})); 'sent'" | Out-Null
    Start-Sleep -Milliseconds $wait
}
function Chrome-Cmd($json, [int]$wait = 500) {
    Eval $script:c "window.ipc.postMessage('$json'); 'sent'" | Out-Null
    Start-Sleep -Milliseconds $wait
}
function Notice { Eval $script:c "document.querySelector('#info .t').textContent" }
function Titles { Eval $script:c "state.tabs.map(t => t.title).join('|')" }
function Read-Settings { Get-Content "$($script:work)\profile\settings.json" -Raw | ConvertFrom-Json }
function Wait-Until([scriptblock]$cond, [int]$seconds = 5) {
    $deadline = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $deadline) {
        try { if (& $cond) { return $true } } catch { }
        Start-Sleep -Milliseconds 300
    }
    return $false
}
# Opens an address in the tab in front and returns a DevTools connection to its page.
function Go($url, [int]$wait = 1500) {
    Chrome-Cmd ('{"cmd":"navigate","text":"' + $url + '"}') $wait
    $t = Wait-Target ($url + '*')
    if ($t) { return Open-Cdp $t }
    return $null
}
function Open-App($extra = @{}, $seed = @{}, $reuse = '', [bool]$needStart = $true) {
    $t = Start-TestApp $Exe $Port $extra $seed $reuse $needStart
    $script:c = Open-Cdp $t.chrome
    return $t
}
function Run-Phase($name, [scriptblock]$body) {
    if ($Only -and $name -notlike "*$Only*") { return }
    "--- $name"
    try { & $body } catch { Check "$name ran to the end" $false ($_.Exception.Message + ' @ line ' + $_.InvocationInfo.ScriptLineNumber) }
}
function Menu-Labels { Eval $script:c "[...document.querySelectorAll('#pop .menu .mi .l')].map(x => x.textContent).join('|')" }
function Close-Menu {
    Eval $script:c "document.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', bubbles: true})); 'ok'" | Out-Null
    Start-Sleep -Milliseconds 500
}

# ---------------------------------------------------------------------------------------------------------- the web
$paras = ''
foreach ($i in 1..6) {
    $paras += "<p>Paragraph $i of the report: giant manta rays are filter feeders that glide through warm seas, sweeping plankton into their wide mouths while cleaner fish tend to their wings.</p>"
}
$article = "<!doctype html><html><head><meta charset=`"utf-8`"><title>The Manta Report</title></head><body><nav><a href=`"/`">Home</a> <a href=`"/about`">About us</a></nav><article><h1>The Manta Report</h1>$paras</article><footer>Footer text of the site.</footer></body></html>"

# The AI service: answers a translation (a JSON array of strings) with "ES: " in front of each, anything else with a fixed text.
$aiScript = @'
param($method, $body)
try { $j = $body | ConvertFrom-Json } catch { $j = $null }
$last = ''
if ($j -and $j.messages) { $last = [string]$j.messages[$j.messages.Count - 1].content }
$reply = 'Plain fake reply.'
if ($last.TrimStart().StartsWith('[')) {
    $items = ConvertFrom-Json -InputObject $last
    $out = @()
    foreach ($s in $items) { $out += ('ES: ' + $s) }
    $reply = ConvertTo-Json -InputObject $out -Compress
} elseif ($last -match 'Summarize this page') {
    $reply = 'FAKE SUMMARY: the manta glides.'
}
$resp = @{ choices = @(@{ index = 0; finish_reason = 'stop'; message = @{ role = 'assistant'; content = $reply } }); usage = @{ prompt_tokens = 120; completion_tokens = 30; total_tokens = 150 } }
@{ type = 'application/json'; body = (ConvertTo-Json -InputObject $resp -Depth 8 -Compress) }
'@
$aiSettings = '{"custom":[{"id":"fake","name":"Fake AI","kind":"openai","base_url":"' + $base + '/v1","model":"fake-model","needs_key":false}],"selected":"fake"}'

try {
    $web = Start-WebServer $webPort @{
        '/article.html' = @{ type = 'text/html'; body = $article }
        '/a.html' = @{ type = 'text/html'; body = (Page 'Alpha') }
        '/b.html' = @{ type = 'text/html'; body = (Page 'Bravo') }
        '/c.html' = @{ type = 'text/html'; body = (Page 'Charlie') }
        '/v1/chat/completions' = @{ script = $aiScript }
    }

    # ------------------------------------------------------------------------------------------------ AI and reading
    Run-Phase 'reading list, reader mode, summarize, translate, token usage' {
        try {
            Open-App @{} @{ 'settings.json' = $aiSettings } | Out-Null
            $url = "$base/article.html"
            $page = Go $url
            Check 'the article page loaded' ($null -ne $page)

            # the reading list
            Say 'reading_add' 900
            $note = Notice
            Check 'Alt+Shift+R puts the page on the reading list' ($note -like '*Added*Manta Report*') $note
            Check 'it is saved in the settings' (Wait-Until { $s = Read-Settings; @($s.reading_list).Count -eq 1 -and @($s.reading_list)[0].url -eq $url })
            Say 'reading_add' 900
            Check 'putting it there twice says so' ((Notice) -like '*already*') (Notice)
            Chrome-Cmd '{"cmd":"navigate","text":"pelagic://reading-list"}' 1500
            $rp = Open-Cdp (Wait-Target 'http://pelagic.localhost/reading-list*')
            Check 'the reading list page shows it' ((Eval $rp "document.querySelectorAll('#list .row').length") -eq 1 -and (Eval $rp "document.querySelector('#list .t').textContent") -eq 'The Manta Report')
            Eval $rp "document.querySelector('#list .row button[title=`"Mark as read`"]').click(); 'ok'" | Out-Null
            Check 'marking it read is saved' (Wait-Until { @((Read-Settings).reading_list)[0].read -eq $true })
            Eval $rp "document.querySelector('#list .row button[title=`"Remove from the reading list`"]').click(); 'ok'" | Out-Null
            Check 'removing it is saved' (Wait-Until { @((Read-Settings).reading_list).Count -eq 0 })

            # reader mode
            $page = Go $url
            Say 'reader' 1800
            $rd = Wait-Target 'http://pelagic.localhost/reader*' 10
            Check 'F9 shows the page in reader view' ($null -ne $rd)
            if ($rd) {
                $text = Eval (Open-Cdp $rd) 'document.body.innerText'
                Check 'the reader page has the article' ($text -like '*Paragraph 3 of the report*' -and $text -like '*The Manta Report*')
                Check 'and leaves the menu and the footer out' ($text -notlike '*About us*' -and $text -notlike '*Footer text*')
                Say 'reader' 1800
                Check 'F9 again goes back to the page' ($null -ne (Wait-Target ($url + '*') 10))
            }

            # summarize: the AI panel opens, and the service is asked with the page text
            $page = Go $url
            Say 'summarize' 5000
            $reqs = @($web.state.log | Where-Object { $_ -like 'POST /v1/chat/completions*' })
            Check 'Summarize asks the AI service' ($reqs.Count -ge 1) "requests: $($reqs.Count)"
            if ($reqs.Count) {
                $last = $reqs[$reqs.Count - 1]
                Check 'with the page text and the question' ($last -like '*filter feeders*' -and $last -like '*Summarize this page*')
            }
            $shown = $false
            foreach ($tg in @(Targets | Where-Object { $_.type -eq 'page' })) {
                try { if ((Eval (Open-Cdp $tg) 'document.body.innerText') -like '*FAKE SUMMARY*') { $shown = $true } } catch { }
            }
            Check 'the answer appears in the AI panel' $shown

            # translate the page
            $page = Go $url
            Chrome-Cmd '{"cmd":"translate","lang":"Spanish"}' 600
            Check 'Translate page says what it is doing' ((Notice) -like '*Spanish*') (Notice)
            Check 'the text of the page is replaced by the translation' (Wait-Until { (Eval $page "document.querySelector('h1').textContent") -like 'ES: *' } 25) (Eval $page "document.querySelector('h1').textContent")
            Check 'the menu knows the page is translated' ((Eval $script:c 'state.translated') -eq $true)
            Check 'the page keeps its links' ((Eval $page "document.querySelectorAll('a').length") -eq 2)
            Chrome-Cmd '{"cmd":"translate","lang":""}' 900
            Check 'Show the original page puts the text back' ((Eval $page "document.querySelector('h1').textContent") -eq 'The Manta Report')
            Check 'and the menu knows' ((Eval $script:c 'state.translated') -eq $false)

            # the menus
            Eval $script:c "document.getElementById('more').click(); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 1500
            $labels = Menu-Labels
            Check 'the menu offers a private window and Delete browsing data' ($labels -like '*New private window*' -and $labels -like '*Delete browsing data*') $labels
            Eval $script:c "[...document.querySelectorAll('#pop .menu .mi')].find(x => x.textContent.includes('More tools')).click(); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 500
            $labels = Menu-Labels
            Check 'More tools has Summarize, Translate page and Token usage' ($labels -like '*Summarize this page with AI*' -and $labels -like '*Translate page*' -and $labels -like '*Token usage*') $labels
            Eval $script:c "[...document.querySelectorAll('#pop .menu .mi')].find(x => x.textContent.includes('Translate page')).click(); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 500
            $labels = Menu-Labels
            Check 'Translate page lists the languages' ($labels -like '*Spanish*French*German*Japanese*') $labels
            Close-Menu

            # token usage
            Say 'usage' 1500
            $up = Open-Cdp (Wait-Target 'http://pelagic.localhost/usage*')
            $sess = Eval $up "document.getElementById('session').innerText"
            Check 'Token usage shows this session' ($sess -like '*calls*tokens*' -and $sess -like '*fake:*') $sess
            $modes = Eval $up "[...document.querySelectorAll('#list .mode')].map(m => m.textContent.split(' ')[0]).join(',')"
            Check 'and the tasks of the log: a chat and a translation' ($modes -like '*chat*' -and $modes -like '*translate*') $modes
            $logPath = "$($script:work)\profile\usage.log"
            $log = if (Test-Path $logPath) { Get-Content $logPath -Raw } else { '' }
            Check "usage.log is written in the Python Pelagic's shape" ($log -match '"usage_version":2' -and $log -match '"mode":"translate"' -and $log -match '"provider":"fake"' -and $log -match '"calls":') $log
        } finally { Stop-TestApp }
    }

    # ------------------------------------------------------------------------------------------------ tabs
    Run-Phase 'pinned tabs, tab menu, mute, moving and closing tabs' {
        try {
            Open-App | Out-Null
            Go "$base/a.html" | Out-Null
            Say 'new_tab' 900; Go "$base/b.html" | Out-Null
            Say 'new_tab' 900; Go "$base/c.html" | Out-Null
            Start-Sleep -Milliseconds 800
            Check 'three tabs' ((Titles) -eq 'Alpha|Bravo|Charlie') (Titles)
            $id = (Eval $script:c 'JSON.stringify(Object.fromEntries(state.tabs.map(t => [t.title, t.id])))') | ConvertFrom-Json
            Check 'the strip draws them' ((Eval $script:c "document.querySelectorAll('#tabs .tab').length") -eq 3)

            Chrome-Cmd ('{"cmd":"tab_pin","id":' + $id.Bravo + ',"on":true}') 700
            Check 'a pinned tab goes to the front' ((Titles) -eq 'Bravo|Alpha|Charlie') (Titles)
            Check 'and is drawn small, with a letter for its site' ((Eval $script:c "(() => { const t = document.querySelector('#tabs .tab'); return t.classList.contains('pin') && !!t.querySelector('.ico'); })()") -eq $true)
            Chrome-Cmd ('{"cmd":"tab_pin","id":' + $id.Charlie + ',"on":true}') 700
            Check 'pinned tabs keep the order they were pinned in' ((Titles) -eq 'Bravo|Charlie|Alpha') (Titles)
            Chrome-Cmd ('{"cmd":"tab_pin","id":' + $id.Bravo + ',"on":false}') 700
            Check 'an unpinned tab goes behind the pinned ones' ((Titles) -eq 'Charlie|Bravo|Alpha') (Titles)
            Chrome-Cmd ('{"cmd":"tab_move","id":' + $id.Alpha + ',"to":0}') 700
            Check 'a tab can not be moved in front of the pinned ones' ((Titles) -eq 'Charlie|Alpha|Bravo') (Titles)
            Chrome-Cmd ('{"cmd":"tab_move","id":' + $id.Alpha + ',"to":2}') 700
            Check 'but it can be moved among the others' ((Titles) -eq 'Charlie|Bravo|Alpha') (Titles)

            # dragging a tab in the strip
            $drag = "(() => { const q = id => document.querySelector('.tab[data-id=`"' + id + '`"]'); const dt = new DataTransfer(); " +
                "q($($id.Alpha)).dispatchEvent(new DragEvent('dragstart', {bubbles: true, dataTransfer: dt})); " +
                "q($($id.Bravo)).dispatchEvent(new DragEvent('dragover', {bubbles: true, cancelable: true, dataTransfer: dt})); " +
                "q($($id.Bravo)).dispatchEvent(new DragEvent('drop', {bubbles: true, cancelable: true, dataTransfer: dt})); return 'ok'; })()"
            Eval $script:c $drag | Out-Null
            Start-Sleep -Milliseconds 700
            Check 'dragging a tab onto another puts it there' ((Titles) -eq 'Charlie|Alpha|Bravo') (Titles)

            # the tab menu
            Eval $script:c "tabMenu(state.tabs[2], 150, 40); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 1200
            $labels = Menu-Labels
            Check 'the tab menu has the usual items' ($labels -like '*New tab to the right*Reload*Duplicate*Pin tab*Mute tab*Close tab*Reopen closed tab*') $labels
            Close-Menu
            Eval $script:c "tabMenu(state.tabs[1], 150, 40); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 1200
            Eval $script:c "[...document.querySelectorAll('#pop .menu .mi')].find(x => x.textContent.includes('Duplicate')).click(); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 2000
            Check 'Duplicate opens a copy right after the tab' ((Titles) -eq 'Charlie|Alpha|Alpha|Bravo') (Titles)

            Chrome-Cmd ('{"cmd":"tab_new_after","id":' + $id.Charlie + '}') 900
            Check 'New tab to the right opens next to the tab' (([int](Eval $script:c 'state.tabs.length')) -eq 5 -and (Eval $script:c 'state.tabs[2].title') -eq 'Alpha') (Titles)

            # sound
            Chrome-Cmd ('{"cmd":"tab_mute","id":' + $id.Bravo + ',"muted":true}') 700
            Check 'a tab can be muted' ((Eval $script:c "state.tabs.find(t => t.id === $($id.Bravo)).muted") -eq $true)
            Check 'its speaker shows in the strip' ((Eval $script:c "(document.querySelector('.tab[data-id=`"$($id.Bravo)`"] .snd') || {}).title") -eq 'Unmute tab')
            Eval $script:c "document.querySelector('.tab[data-id=`"$($id.Bravo)`"] .snd').click(); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 600
            Check 'clicking the speaker unmutes it' ((Eval $script:c "state.tabs.find(t => t.id === $($id.Bravo)).muted") -eq $false)

            # reload
            $before = @($web.state.log | Where-Object { $_ -like 'GET /b.html*' }).Count
            Chrome-Cmd ('{"cmd":"tab_reload","id":' + $id.Bravo + '}') 1800
            $after = @($web.state.log | Where-Object { $_ -like 'GET /b.html*' }).Count
            Check 'Reload loads the tab again' ($after -gt $before) "$before -> $after"

            # closing keeps the pinned tabs
            Chrome-Cmd ('{"cmd":"close_others","id":' + $id.Alpha + '}') 1000
            Check 'Close other tabs leaves the pinned one' ((Titles) -like 'Charlie|Alpha*' -and ([int](Eval $script:c 'state.tabs.length')) -eq 2) (Titles)
            Chrome-Cmd ('{"cmd":"tab_pin","id":' + $id.Alpha + ',"on":true}') 700
            Chrome-Cmd ('{"cmd":"close_right","id":' + $id.Charlie + '}') 1000
            Check 'Close tabs to the right leaves pinned ones too' (([int](Eval $script:c 'state.tabs.length')) -eq 2) (Titles)
            Chrome-Cmd ('{"cmd":"tab_pin","id":' + $id.Alpha + ',"on":false}') 700
            Chrome-Cmd ('{"cmd":"close_right","id":' + $id.Charlie + '}') 1000
            Check 'and closes the others' (([int](Eval $script:c 'state.tabs.length')) -eq 1) (Titles)
            Say 'reopen' 1500
            Check 'Reopen closed tab brings one back' (([int](Eval $script:c 'state.tabs.length')) -eq 2) (Titles)
        } finally { Stop-TestApp }
    }

    # ------------------------------------------------------------------------------------------------ the session
    Run-Phase 'session restore after a proper close and after a crash' {
        $work = $null
        try {
            Open-App | Out-Null
            $work = $script:work
            Go "$base/a.html" | Out-Null
            Say 'new_tab' 900; Go "$base/b.html" | Out-Null
            Say 'new_tab' 900; Go "$base/c.html" | Out-Null
            Start-Sleep -Milliseconds 800
            $id = (Eval $script:c 'JSON.stringify(Object.fromEntries(state.tabs.map(t => [t.title, t.id])))') | ConvertFrom-Json
            Chrome-Cmd ('{"cmd":"tab_pin","id":' + $id.Bravo + ',"on":true}') 700
            Chrome-Cmd ('{"cmd":"select","id":' + $id.Alpha + '}') 900
            Start-Sleep -Seconds 3
            $s = Read-Settings
            Check 'the open pages are saved, pinned ones first' ((@($s.session) -join '|') -eq "$base/b.html|$base/a.html|$base/c.html") (@($s.session) -join '|')
            Check 'with the page in front' ($s.session_active -eq 1) "$($s.session_active)"
            Check 'and which one is pinned' (@($s.session_layout.tabs)[0].pinned -eq $true)
            Check 'the run is marked as started' ($s.running -eq $true)
            Say 'close_window' 500
            Check 'the window closes' (Wait-AppExit 25)
            Check 'a proper close clears the mark' ((Read-Settings).running -eq $false)
            Stop-TestApp -Keep

            # next start: the tabs come back, no complaint
            Open-App @{} @{} $work $false | Out-Null
            Start-Sleep -Seconds 3
            Check 'the tabs of last time come back' ((Titles) -eq 'Bravo|Alpha|Charlie') (Titles)
            Check 'the pinned one is still pinned' ((Eval $script:c 'state.tabs[0].pinned') -eq $true)
            Check 'and the page in front is the same' ((Eval $script:c 'state.tabs.findIndex(t => t.active)') -eq 1)
            Check 'there is no complaint after a proper close' ((Eval $script:c "getComputedStyle(document.getElementById('info')).display") -eq 'none')
            Check 'the page in front is loaded' ($null -ne (Wait-Target "$base/a.html*" 10))
            # a crash: the app ends without closing
            Stop-TestApp -Keep
            Open-App @{} @{} $work $false | Out-Null
            Start-Sleep -Seconds 4
            Check 'after a crash the tabs come back as well' ((Titles) -eq 'Bravo|Alpha|Charlie') (Titles)
            Check 'and it says so' ((Notice) -like '*didn''t close properly*') (Notice)
        } finally { Stop-TestApp }
    }

    # ------------------------------------------------------------------------------------------------ workspaces
    Run-Phase 'workspaces: named sets of tabs' {
        try {
            Open-App | Out-Null
            Go "$base/a.html" | Out-Null
            Say 'new_tab' 900; Go "$base/b.html" | Out-Null
            Start-Sleep -Milliseconds 800
            Check 'the workspace in use is Main, the only one' ((Eval $script:c 'state.workspace') -eq 'Main' -and (Eval $script:c 'state.workspaces.join("|")') -eq 'Main')

            # a new one, named in the box the menu opens
            Eval $script:c "askName('Name the new workspace', '', (n) => send('workspace_new', {name: n})); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 1200
            Check 'the name box opens' ((Eval $script:c "!!document.getElementById('askname')") -eq $true)
            Eval $script:c "(() => { const i = document.getElementById('askname'); i.value = 'Games'; i.dispatchEvent(new KeyboardEvent('keydown', {key: 'Enter', bubbles: true})); return 'ok'; })()" | Out-Null
            Start-Sleep -Milliseconds 2500
            Check 'a name and Enter make the workspace and switch to it' ((Eval $script:c 'state.workspace') -eq 'Games') (Eval $script:c 'state.workspace')
            Check 'it starts with one empty tab' (([int](Eval $script:c 'state.tabs.length')) -eq 1) (Titles)
            Check 'and says which workspace it is' ((Notice) -like '*Workspace: Games*') (Notice)
            Check 'the tabs of Main are kept' (Wait-Until { $s = Read-Settings; @($s.workspaces.Main.tabs).Count -eq 2 -and $s.workspace -eq 'Games' })
            Go "$base/c.html" | Out-Null
            Start-Sleep -Milliseconds 800

            # back to Main: its tabs come back, the one in front the same
            Chrome-Cmd '{"cmd":"workspace_switch","name":"Main"}' 3000
            Check 'switching brings the other workspace tabs back' ((Titles) -eq 'Alpha|Bravo') (Titles)
            Check 'with the tab that was in front' ((Eval $script:c 'state.tabs.findIndex(t => t.active)') -eq 1)
            Check 'its page loads' ($null -ne (Wait-Target "$base/b.html*" 10))
            Check 'Games keeps its page' (Wait-Until { @((Read-Settings).workspaces.Games.tabs)[0] -eq "$base/c.html" })

            # the menu
            Eval $script:c "document.getElementById('more').click(); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 1500
            Eval $script:c "[...document.querySelectorAll('#pop .menu .mi')].find(x => x.textContent.includes('Tabs')).click(); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 500
            Eval $script:c "[...document.querySelectorAll('#pop .menu .mi')].find(x => x.textContent.includes('Workspaces')).click(); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 500
            $labels = Menu-Labels
            Check 'the menu lists them with New, Rename and Delete' ($labels -like '*Games*Main*New workspace*Rename*Delete a workspace*') $labels
            Close-Menu

            # rename the one in use, switch by making one that exists, delete the other
            Chrome-Cmd '{"cmd":"workspace_rename","name":"Work"}' 1000
            Check 'renaming changes the name in use' ((Eval $script:c 'state.workspace') -eq 'Work' -and (Eval $script:c 'state.workspaces.join("|")') -eq 'Games|Work') (Eval $script:c 'state.workspaces.join("|")')
            Check 'and keeps its tabs' (Wait-Until { $s = Read-Settings; @($s.workspaces.Work.tabs).Count -eq 2 -and $null -eq $s.workspaces.Main })
            Chrome-Cmd '{"cmd":"workspace_rename","name":"Games"}' 1000
            Check 'a name that is taken is refused' ((Eval $script:c 'state.workspace') -eq 'Work' -and (Notice) -like '*already a workspace*') (Notice)
            Chrome-Cmd '{"cmd":"workspace_new","name":"Games"}' 3000
            Check 'making one that exists switches to it' ((Eval $script:c 'state.workspace') -eq 'Games' -and (Eval $script:c 'state.tabs[0].url') -like "$base/c.html*") (Eval $script:c 'state.tabs[0].url')
            Chrome-Cmd '{"cmd":"workspace_delete","name":"Games"}' 700
            Check 'the one in use can not be deleted' ((Eval $script:c 'state.workspaces.join("|")') -eq 'Games|Work')
            Chrome-Cmd '{"cmd":"workspace_delete","name":"Work"}' 700
            Check 'another one can' ((Eval $script:c 'state.workspaces.join("|")') -eq 'Games')
        } finally { Stop-TestApp }
    }

    # ------------------------------------------------------------------------------------------------ split view
    Run-Phase 'split view: two tabs side by side' {
        try {
            Open-App | Out-Null
            $a = Go "$base/a.html"
            Say 'new_tab' 900; $b = Go "$base/b.html"
            Say 'new_tab' 900; $c = Go "$base/c.html"
            Start-Sleep -Milliseconds 800
            $id = (Eval $script:c 'JSON.stringify(Object.fromEntries(state.tabs.map(t => [t.title, t.id])))') | ConvertFrom-Json
            Chrome-Cmd ('{"cmd":"select","id":' + $id.Alpha + '}') 900
            $full = [int](Eval $a 'window.innerWidth')
            Check 'a page fills the window' ($full -gt 600) "$full"
            Check 'no split yet' ($null -eq (Eval $script:c 'state.split'))

            Say 'split_view' 1500
            $pair = Eval $script:c 'JSON.stringify(state.split)'
            Check 'Ctrl+Shift+E splits the tab in front with the next one' ($pair -eq "[$($id.Alpha),$($id.Bravo)]") $pair
            $wa = [int](Eval $a 'window.innerWidth'); $wb = [int](Eval $b 'window.innerWidth')
            Check 'each of the two pages has half of the window' ([math]::Abs($wa - ($full - 4) / 2) -le 8 -and [math]::Abs($wb - ($full - 4) / 2) -le 8) "$full -> $wa, $wb"
            Check 'both are on screen' ((Eval $a 'document.visibilityState') -eq 'visible' -and (Eval $b 'document.visibilityState') -eq 'visible')
            Check 'the third tab is not' ((Eval $c 'document.visibilityState') -eq 'hidden')
            Check 'the strip marks both tabs' ((Eval $script:c "document.querySelectorAll('#tabs .tab.insplit').length") -eq 2)

            # clicking into the other half: the engine is asked to give that page the keyboard, as a click would
            Cdp $b 'Page.bringToFront' @{} | Out-Null
            Start-Sleep -Milliseconds 1200
            Check 'clicking into the other half makes it the tab you are on' ((Eval $script:c 'state.tabs.find(t => t.active).title') -eq 'Bravo') (Eval $script:c 'state.tabs.find(t => t.active).title')
            Chrome-Cmd ('{"cmd":"select","id":' + $id.Alpha + '}') 900

            # the other half becomes the tab you are on; the pair stays on screen
            Chrome-Cmd ('{"cmd":"select","id":' + $id.Bravo + '}') 900
            Check 'choosing the other half makes it the tab you are on' ((Eval $script:c 'state.tabs.find(t => t.active).title') -eq 'Bravo')
            Check 'and both stay on screen' ((Eval $a 'document.visibilityState') -eq 'visible' -and (Eval $b 'document.visibilityState') -eq 'visible' -and [int](Eval $a 'window.innerWidth') -lt $full * 0.6)

            # another tab takes the whole window; coming back shows the pair again
            Chrome-Cmd ('{"cmd":"select","id":' + $id.Charlie + '}') 900
            Check 'a tab outside the pair has the whole window' ([int](Eval $c 'window.innerWidth') -ge $full - 2 -and (Eval $a 'document.visibilityState') -eq 'hidden' -and (Eval $b 'document.visibilityState') -eq 'hidden')
            Chrome-Cmd ('{"cmd":"select","id":' + $id.Alpha + '}') 900
            Check 'back on one of the pair, both are shown again' ((Eval $b 'document.visibilityState') -eq 'visible' -and [int](Eval $b 'window.innerWidth') -lt $full * 0.6)

            # put apart again
            Say 'split_view' 1200
            Check 'Ctrl+Shift+E again ends the split' ($null -eq (Eval $script:c 'state.split') -and (Eval $b 'document.visibilityState') -eq 'hidden' -and [int](Eval $a 'window.innerWidth') -ge $full - 2)

            # from the tab menu, with another tab
            Eval $script:c "tabMenu(state.tabs.find(t => t.title === 'Charlie'), 150, 40); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 1200
            $labels = Menu-Labels
            Check 'the tab menu offers to show a tab side by side' ($labels -like '*Show side by side with this tab*') $labels
            Eval $script:c "[...document.querySelectorAll('#pop .menu .mi')].find(x => x.textContent.includes('side by side')).click(); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 1500
            $pair = Eval $script:c 'JSON.stringify(state.split)'
            Check 'it splits the tab in front with that one' ($pair -eq "[$($id.Alpha),$($id.Charlie)]") $pair

            # closing a half ends the split
            Chrome-Cmd ('{"cmd":"close","id":' + $id.Charlie + '}') 1200
            $left = [int](Eval $a 'window.innerWidth')
            Check 'closing one half ends the split' ($null -eq (Eval $script:c 'state.split') -and $left -ge $full - 2) "split: $(Eval $script:c 'JSON.stringify(state.split)'), width $left of $full"
            $err = ''
            if (Test-Path "$($script:work)\app-stderr.txt") { $err += Get-Content "$($script:work)\app-stderr.txt" -Raw }   # (+= keeps it a string when the file is empty)
            Check 'the engine hook for clicks in the other half is in place' (-not $err.Contains('clicking the other half')) $err
        } finally { Stop-TestApp }
    }

    # ------------------------------------------------------------------------------------------------ private window
    Run-Phase 'private window (started directly) and the new private window key' {
        try {
            $parent = Join-Path ([IO.Path]::GetTempPath()) "pelagic-check-parent-$PID"
            New-Item -ItemType Directory -Force $parent | Out-Null
            $seed = @{ 'settings.json' = ('{"session":["' + $base + '/c.html"],"session_active":0}') }
            Open-App @{ PELAGIC_PRIVATE = '1'; PELAGIC_PARENT_HOME = $parent } $seed | Out-Null
            Check 'a private window knows it is private' ((Eval $script:c 'state.private') -eq $true)
            Check 'and shows it' ((Eval $script:c "getComputedStyle(document.getElementById('priv')).display") -eq 'block')
            Check 'it does not bring back the tabs of the profile' (([int](Eval $script:c 'state.tabs.length')) -eq 1) (Titles)
            Check 'it marks its folder as in use' (Test-Path "$($script:work)\profile\private.pid")
            $page = Go "$base/a.html"
            Go "$base/b.html" | Out-Null
            Start-Sleep -Seconds 5
            $hist = "$($script:work)\profile\history.json"
            $n = if (Test-Path $hist) { ([regex]::Matches((Get-Content $hist -Raw), '"url"')).Count } else { 0 }
            Check 'it keeps no history' ($n -eq 0) "entries: $n"
            $after = Read-Settings
            Check 'and writes no session' (-not ($after.PSObject.Properties.Name -contains 'session_layout') -and @($after.session)[0] -eq "$base/c.html")
            Eval $script:c "document.getElementById('more').click(); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 1500
            Check 'its menu still has New private window' ((Menu-Labels) -like '*New private window*') (Menu-Labels)
            Close-Menu
            Stop-TestApp
            Remove-Item -LiteralPath $parent -Recurse -Force -ErrorAction SilentlyContinue

            # Ctrl+Shift+N from a normal window starts another process with its own folder
            Open-App | Out-Null
            Go "$base/a.html" | Out-Null
            $mine = $script:app.Id
            $beforeDirs = @(Get-ChildItem ([IO.Path]::GetTempPath()) -Directory -Filter 'pelagic-private-*' | ForEach-Object Name)
            Say 'private_window' 2500
            $kid = $null
            Wait-Until { $script:kid = @(Get-CimInstance Win32_Process -Filter "Name='pelagic.exe'" | Where-Object { $_.ParentProcessId -eq $mine })[0]; [bool]$script:kid } 20 | Out-Null
            $kid = $script:kid
            Check 'Ctrl+Shift+N starts another Pelagic' ($null -ne $kid)
            $newDir = $null
            Wait-Until { $script:nd = @(Get-ChildItem ([IO.Path]::GetTempPath()) -Directory -Filter 'pelagic-private-*' | Where-Object { $beforeDirs -notcontains $_.Name })[0]; [bool]$script:nd } 10 | Out-Null
            $newDir = $script:nd
            Check 'with a folder of its own' ($null -ne $newDir)
            if ($newDir) {
                Start-Sleep -Seconds 2
                $copy = Get-Content (Join-Path $newDir.FullName 'settings.json') -Raw -ErrorAction SilentlyContinue
                Check 'which starts from a copy of the settings, without the tabs and history' ($copy -and $copy -notmatch '"session"' -and -not (Test-Path (Join-Path $newDir.FullName 'history.json')))
                Check 'and no sync place or automations' ($copy -match '"sync_folder":\s*""' -and $copy -match '"watchers":\s*\[\s*\]')
            }
            # only the test's own process and its folder are ended and removed
            if ($kid) {
                Stop-Process -Id $kid.ProcessId -Force -Confirm:$false -ErrorAction SilentlyContinue
                Start-Sleep -Seconds 2
                if ($newDir) {
                    Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -like "*$($newDir.Name)*" } |
                        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -Confirm:$false -ErrorAction SilentlyContinue }
                    Start-Sleep -Seconds 2
                    Remove-Item -LiteralPath $newDir.FullName -Recurse -Force -Confirm:$false -ErrorAction SilentlyContinue
                }
            }
        } finally { Stop-TestApp }
    }

    # ------------------------------------------------------------------------------------------------ files from the computer
    Run-Phase 'Markdown and text files from the computer' {
        try {
            Open-App | Out-Null
            $docs = Join-Path $script:work 'my docs'
            New-Item -ItemType Directory -Force $docs | Out-Null
            $utf8 = New-Object Text.UTF8Encoding $false
            $notes = @'
# Shopping list

Things to get **today**, see [the other list](other.md) and <https://example.com>.

- milk
- bread
  - brown
- [x] eggs

```
code <stays> as written
```

| Item | Price |
|------|------:|
| Tea  | 2.50  |

> [!TIP]
> Go early.

<script>document.title = "hacked"</script>
'@
            [IO.File]::WriteAllText("$docs\notes.md", $notes, $utf8)
            [IO.File]::WriteAllText("$docs\other.md", "# Other list`n`nJust *one* thing.`n", $utf8)
            [IO.File]::WriteAllBytes("$docs\readme.txt", [Text.Encoding]::ASCII.GetBytes("Plain <b>text</b>`r`n  keeps   its spacing`r`n"))
            [IO.File]::WriteAllBytes("$docs\mac.txt", [Text.Encoding]::ASCII.GetBytes("one`rtwo`r"))
            [IO.File]::WriteAllText("$docs\data.json", '{"a":1,"b":[1,2]}', $utf8)
            [IO.File]::WriteAllBytes("$docs\old.txt", [Text.Encoding]::GetEncoding(1252).GetBytes("caf$([char]0xE9) in Windows-1252"))
            $addr = { Eval $script:c "document.getElementById('addr').value" }
            # (typed into the address bar as a path, the way "Open with" and Ctrl+O hand files over)
            $open = { param($path) Chrome-Cmd ('{"cmd":"navigate","text":"' + $path.Replace('\', '/') + '"}') 1500 }
            & $open "$docs\notes.md"
            $t = Wait-Target 'file:///*fileview-*' 10
            Check 'a Markdown file opens in a page of its own' ($null -ne $t)
            $p = Open-Cdp $t
            Check 'the tab is named after the file' (Wait-Until { (Eval $p 'document.title') -eq 'notes.md' }) (Eval $p 'document.title')
            Check 'the address bar shows the file, not the page made for it' (Wait-Until { $a = & $addr; $a -like 'file:///*/notes.md' -and $a -notlike '*fileview-*' }) (& $addr)
            Check 'it is formatted' ((Eval $p "document.querySelector('main h1').textContent") -eq 'Shopping list' -and (Eval $p "document.querySelectorAll('main li').length") -eq 4 -and (Eval $p "document.querySelector('main strong').textContent") -eq 'today')
            Check 'tables and code blocks too' ((Eval $p "document.querySelector('main td:last-child').style.textAlign") -eq 'right' -and (Eval $p "document.querySelector('main pre').textContent") -eq 'code <stays> as written')
            Check "the file's script doesn't run" ((Eval $p 'document.title') -eq 'notes.md' -and (Eval $p "document.querySelectorAll('script').length") -eq 0)
            Check 'a ticked task shows ticked, an alert as an alert' ((Eval $p "document.querySelector('main').innerText") -like "*$([char]0x2611) eggs*" -and (Eval $p "document.querySelector('.alert-title').textContent") -eq 'Tip')
            Check 'it uses the dark reading colours by default' ((Eval $p 'getComputedStyle(document.body).backgroundColor') -eq 'rgb(22, 24, 29)')
            $click = { param($label) Eval $p "[...document.querySelectorAll('.bar a')].find(a => a.textContent == '$label').click(); 'ok'" | Out-Null }
            & $click 'Show source'
            Check 'Show source shows the Markdown as written' (Wait-Until { ([string](Eval $p "(document.querySelector('pre.text') || {}).textContent || ''")).StartsWith('# Shopping list') })
            Check 'the address bar still shows the file' ((& $addr) -like '*/notes.md') (& $addr)
            & $click 'Show formatted'
            Check 'and back to formatted' (Wait-Until { (Eval $p "!!document.querySelector('main h1')") -eq $true })
            & $click 'Light'
            Check 'the colour choice is remembered (shared with reader view)' (Wait-Until { (Read-Settings).reader_theme -eq 'light' })
            Check 'and shown' (Wait-Until { (Eval $p 'getComputedStyle(document.body).backgroundColor') -eq 'rgb(255, 255, 255)' })
            & $click 'Dark'
            Wait-Until { (Read-Settings).reader_theme -eq 'dark' } | Out-Null
            # a link to another Markdown file, Reload, Back
            Eval $p "document.querySelector('main a[href=`"other.md`"]').click(); 'ok'" | Out-Null
            Check 'a link to another Markdown file opens it the same way' (Wait-Until { (Eval $p 'document.title') -eq 'other.md' -and (& $addr) -like '*/other.md' }) (& $addr)
            [IO.File]::WriteAllText("$docs\other.md", "# Other list, edited`n", $utf8)
            Say 'reload' 1500
            Check 'Reload (F5) shows changes made to the file' (Wait-Until { (Eval $p "document.querySelector('main h1').textContent") -eq 'Other list, edited' }) (Eval $p "document.querySelector('main h1').textContent")
            Say 'back' 1500
            Check 'Back returns to the first file' (Wait-Until { (Eval $p 'document.title') -eq 'notes.md' -and (& $addr) -like '*/notes.md' }) (& $addr)
            # text files
            & $open "$docs\readme.txt"
            Check 'a text file gets the readable page' (Wait-Until { (Eval $p 'document.title') -eq 'readme.txt' })
            $text = Eval $p "document.querySelector('pre.text').textContent"
            Check 'its text is shown exactly, not as HTML' ($text -ceq "Plain <b>text</b>`n  keeps   its spacing`n") $text
            Check 'no source link for plain text' ((Eval $p "document.querySelector('.bar').innerText.includes('source')") -eq $false)
            & $open "$docs\mac.txt"
            Wait-Until { (Eval $p 'document.title') -eq 'mac.txt' } | Out-Null
            Check 'old Mac line endings too' ((Eval $p "document.querySelector('pre.text').textContent") -ceq "one`ntwo`n")
            & $open "$docs\data.json"
            Wait-Until { (Eval $p 'document.title') -eq 'data.json' } | Out-Null
            Check 'JSON is laid out to read' (([string](Eval $p "document.querySelector('pre.text').textContent")).Contains('"b": ['))
            & $open "$docs\old.txt"
            Wait-Until { (Eval $p 'document.title') -eq 'old.txt' } | Out-Null
            Check 'older Windows text files read correctly' ((Eval $p 'document.body.innerText') -like "*caf$([char]0xE9) in*")
            $urls = Eval $script:c "state.tabs.map(t => t.url).join('|')"
            Check 'the tab list has the file, not the page made for it' ($urls -like '*/old.txt*' -and $urls -notlike '*fileview-*') $urls
            # an .html file is still a web page
            [IO.File]::WriteAllText("$docs\page.html", '<title>My page</title><h1 id=h>Hello from a file</h1>', $utf8)
            & $open "$docs\page.html"
            Check 'an .html file opens as a normal web page' (Wait-Until { (Eval $p 'document.title') -eq 'My page' -and (Eval $p 'location.href') -like '*/page.html' })
            # "Open with" while Pelagic is open: the new launch hands the file to this window and ends
            [IO.File]::WriteAllText("$docs\sent over.md", "# Sent over`n", $utf8)
            $second = Start-Process (Resolve-Path $Exe).Path -ArgumentList "`"$docs\sent over.md`"" -PassThru -NoNewWindow
            $ended = $second.WaitForExit(20000)
            if (-not $ended) { Stop-Process -Id $second.Id -Force -Confirm:$false -ErrorAction SilentlyContinue }
            Check 'a second launch with a Markdown file hands it over and ends' $ended
            Check 'and it opens in a new tab that stands for the file' (Wait-Until { $script:u = Eval $script:c "state.tabs.map(t => t.url).join('|')"; $script:u -like '*/sent*over.md*' -and $script:u -notlike '*fileview-*' } 10) $script:u
            Wait-Until { (Titles) -like '*sent over.md*' } 5 | Out-Null
            $sentTitles = Titles
            Check 'with the file as the tab title' ($sentTitles -like '*sent over.md*') $sentTitles
        } finally { Stop-TestApp }
    }

    # ------------------------------------------------------------------------------------------------ delete browsing data
    Run-Phase 'Delete browsing data' {
        try {
            $old = '[{"url":"' + $base + '/old.html","title":"Old page","visits":3,"last":' + ([DateTimeOffset]::UtcNow.ToUnixTimeSeconds() - 172800) + '}]'
            Open-App @{} @{ 'history.json' = $old } | Out-Null
            $page = Go "$base/a.html"
            Eval $page "document.cookie = 'pelagic_check=1; max-age=3600; path=/'; document.cookie" | Out-Null
            Go "$base/b.html" | Out-Null
            Say 'clear_data' 1800
            $cp = Open-Cdp (Wait-Target 'http://pelagic.localhost/clear*')
            Check 'Ctrl+Shift+Del opens Delete browsing data' ((Eval $cp 'document.title') -eq 'Delete browsing data')
            Check 'it says how many pages the history has' ((Eval $cp "document.querySelector('.opts').innerText") -like '*pages in the history*')
            Eval $cp "document.getElementById('range').value = 'hour'; document.getElementById('go').click(); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 600
            Check 'it asks first' ((Eval $cp "!!document.querySelector('.modal')") -eq $true)
            Eval $cp "document.querySelector('.modal button.danger').click(); 'ok'" | Out-Null
            Check 'it says what was deleted' (Wait-Until { (Eval $cp "document.getElementById('status').textContent") -like 'Deleted*' } 20) (Eval $cp "document.getElementById('status').textContent")
            $hist = Get-Content "$($script:work)\profile\history.json" -Raw
            Check 'the last hour of history is gone, older pages stay' ($hist -like '*old.html*' -and $hist -notlike '*a.html*' -and $hist -notlike '*b.html*') $hist
            $page = Go "$base/a.html"
            Check 'the cookies are gone' ((Eval $page 'document.cookie') -notlike '*pelagic_check*') (Eval $page 'document.cookie')
            # everything
            Say 'clear_data' 1500
            $cp = Open-Cdp (Wait-Target 'http://pelagic.localhost/clear*')
            Eval $cp "document.getElementById('range').value = 'all'; document.getElementById('go').click(); 'ok'" | Out-Null
            Start-Sleep -Milliseconds 600
            Eval $cp "document.querySelector('.modal button.danger').click(); 'ok'" | Out-Null
            Wait-Until { (Eval $cp "document.getElementById('status').textContent") -like 'Deleted*' } 20 | Out-Null
            $hist = Get-Content "$($script:work)\profile\history.json" -Raw
            Check 'all time clears the whole history' ($hist.Trim() -eq '[]') $hist
            Check 'with nothing ticked there is nothing to delete' ((Eval $cp "document.querySelectorAll('.opt input').forEach(i => { i.checked = false; i.dispatchEvent(new Event('change')); }); document.getElementById('go').disabled") -eq $true)
        } finally { Stop-TestApp }
    }
} finally {
    Stop-WebServer $web
}
"failures: $($script:fails)"
exit $script:fails
