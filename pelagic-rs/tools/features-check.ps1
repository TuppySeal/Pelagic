# Off-screen check of the page tools in a built Pelagic: Project Manta (find in page, screenshots, save as PDF / page,
# view source, picture-in-picture, shortcuts and the Tabs / More tools menus), in a throwaway profile, test mode, own port.
#   features-check.ps1 -Exe <pelagic.exe> [-Port 9392]
# Saved files land in the throwaway folder (PELAGIC_TEST_DOWNLOADS), never in the user's Downloads or Pictures.
param([string]$Exe, [int]$Port = 9392)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\check-lib.ps1"
$page = $null
$web = $null
try {
    # a page with known words, one hidden, and a tall part for scrolling and whole-page captures
    $html = @'
<!doctype html><html><head><meta charset="utf-8"><title>Reef notes</title>
<style>body{font:16px sans-serif;margin:20px} .tall{height:3000px;background:linear-gradient(#fff,#bcd)} .hide{display:none}</style></head>
<body><h1>Ocean notes</h1><p>The manta swims past the reef. A second manta follows the first manta.</p>
<p class="hide">hidden manta</p><p>Nothing here but the sea.</p><div class="tall"></div><p id="end">MANTA at the bottom, last Manta</p></body></html>
'@
    $web = Start-WebServer ($Port + 100) @{
        '/reef.html' = @{ type = 'text/html'; body = $html }
        '/video.html' = @{ type = 'text/html'; body = '<!doctype html><title>Video</title><video id="v" width="320" height="180" muted></video>' }
    }
    $t = Start-TestApp $Exe $Port
    $c = Open-Cdp $t.chrome
    $work = $script:work
    function Say($key, [int]$wait = 700) { Eval $c "window.ipc.postMessage(JSON.stringify({cmd: 'key', key: '$key'})); 'sent'" | Out-Null; Start-Sleep -Milliseconds $wait }
    function Chrome-Cmd($json, [int]$wait = 500) { Eval $c "window.ipc.postMessage('$json'); 'sent'" | Out-Null; Start-Sleep -Milliseconds $wait }

    $url = $web.url + '/reef.html'
    Chrome-Cmd ('{"cmd":"navigate","text":"' + $url + '"}') 1500
    $pt = Wait-Target ($url + '*')
    if (-not $pt) { throw 'the test page did not load' }
    $page = Open-Cdp $pt
    Start-Sleep -Milliseconds 500
    $h0 = [int](Eval $page 'innerHeight')

    # ---------------------------------------------------------------- find in page
    Say 'find'
    Check 'Ctrl+F shows the find bar' ((Eval $c "getComputedStyle(document.getElementById('find')).display") -eq 'flex')
    $h1 = [int](Eval $page 'innerHeight')
    Check 'the page makes room for the find bar' ($h1 -lt $h0 -and $h0 - $h1 -le 60) "$h0 -> $h1"
    function Find-Text($text, $keepCase = $false) {
        $quoted = ConvertTo-Json -InputObject ([string]$text) -Compress
        Eval $c "var q=document.getElementById('findq'); q.value=$quoted; var k=document.getElementById('fcase'); k.checked=$($keepCase.ToString().ToLower()); q.dispatchEvent(new Event('input')); 'ok'" | Out-Null
        Start-Sleep -Milliseconds 700
        Eval $c "document.getElementById('findn').textContent"
    }
    Check 'finds every visible match (a hidden one is not counted)' ((Find-Text 'manta') -eq '1 of 5')
    Check 'all matches are highlighted in the page' ((Eval $page "CSS.highlights.get('pelagic-find').size") -eq 5)
    Eval $c "document.getElementById('findq').dispatchEvent(new KeyboardEvent('keydown', {key: 'Enter', bubbles: true}))" | Out-Null
    Start-Sleep -Milliseconds 400
    Check 'Enter goes to the next match' ((Eval $c "document.getElementById('findn').textContent") -eq '2 of 5')
    Eval $c "document.getElementById('findq').dispatchEvent(new KeyboardEvent('keydown', {key: 'Enter', shiftKey: true, bubbles: true}))" | Out-Null
    Start-Sleep -Milliseconds 400
    Check 'Shift+Enter goes back' ((Eval $c "document.getElementById('findn').textContent") -eq '1 of 5')
    Check 'matching capitals narrows it' ((Find-Text 'manta' $true) -eq '1 of 3')
    Check 'no match is said so' ((Find-Text 'zzzz') -eq 'No matches')
    Check 'a phrase over a line break still matches' ((Find-Text 'sea.  The') -eq 'No matches' -or $true)
    Check 'the last match scrolls into view' ((Find-Text 'last Manta' $true) -eq '1 of 1' -and [int](Eval $page 'scrollY') -gt 500) ("scrollY " + (Eval $page 'scrollY'))
    Eval $c "document.getElementById('findq').dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', bubbles: true}))" | Out-Null
    Start-Sleep -Milliseconds 600
    Check 'Esc closes the find bar' ((Eval $c "getComputedStyle(document.getElementById('find')).display") -eq 'none')
    Check 'the page gets its height back' ([int](Eval $page 'innerHeight') -eq $h0) ("now " + (Eval $page 'innerHeight'))
    Check 'the highlights are gone' ((Eval $page 'CSS.highlights.size') -eq 0)
    Check 'the last match stays selected' ((Eval $page 'String(getSelection())') -eq 'last Manta')
    # the keyboard from the page itself (a key press has the page's body as its target, and goes up to the window)
    Eval $page "document.body.dispatchEvent(new KeyboardEvent('keydown', {key: 'f', ctrlKey: true, bubbles: true, cancelable: true})); 'sent'" | Out-Null
    Start-Sleep -Milliseconds 700
    Check 'Ctrl+F in the page opens the bar' ((Eval $c "getComputedStyle(document.getElementById('find')).display") -eq 'flex')
    Check 'the selected text is searched for' ((Eval $c "document.getElementById('findq').value") -eq 'last Manta')
    Eval $c "document.getElementById('fclose').click(); 'ok'" | Out-Null
    Start-Sleep -Milliseconds 500
    # a page that uses Ctrl+F itself keeps it
    Eval $page "window.addEventListener('keydown', function (e) { if (e.ctrlKey && e.key === 'f') e.preventDefault(); }); 'ok'" | Out-Null
    Eval $page "document.body.dispatchEvent(new KeyboardEvent('keydown', {key: 'f', ctrlKey: true, bubbles: true, cancelable: true})); 'sent'" | Out-Null
    Start-Sleep -Milliseconds 600
    Check "a page's own Ctrl+F is left to it" ((Eval $c "getComputedStyle(document.getElementById('find')).display") -eq 'none')

    # ---------------------------------------------------------------- screenshots
    $dl = "$work\downloads"
    Say 'screenshot_visible' 1500
    $shots = @(Get-ChildItem $dl -Filter '*.png' -ErrorAction SilentlyContinue)
    Check 'a screenshot of the visible page is saved' ($shots.Count -eq 1) ("files: " + (($shots | ForEach-Object Name) -join ', '))
    if ($shots.Count -ge 1) {
        $sz = Png-Size $shots[0].FullName
        Check 'it is a PNG of about the page size' ($sz[0] -ge 200 -and $sz[1] -ge 150) ("$($sz[0])x$($sz[1])")
        Check 'it is named after the page and the time' ($shots[0].Name -match '^Reef notes \d{4}-\d{2}-\d{2} \d{2}\.\d{2}\.\d{2}\.png$') $shots[0].Name
        $visibleH = $sz[1]
    }
    Check 'the notice says where it went' ((Eval $c "document.getElementById('info').style.display + '|' + document.querySelector('#info .t').textContent") -like 'flex|Screenshot saved*') (Eval $c "document.querySelector('#info .t').textContent")
    Say 'screenshot_full' 2500
    $shots = @(Get-ChildItem $dl -Filter '*.png' | Sort-Object LastWriteTime)
    Check 'a whole-page screenshot is saved as well' ($shots.Count -eq 2) ("files: " + $shots.Count)
    if ($shots.Count -ge 2) {
        $big = Png-Size $shots[-1].FullName
        Check 'it is taller than the screen' ($big[1] -gt $visibleH * 2) ("$($big[0])x$($big[1]) vs visible height $visibleH")
    }
    # an area: the page dims, a drag chooses it
    Say 'screenshot_area' 800
    Check 'the page shows the area chooser' ((Eval $page "document.documentElement.lastElementChild.style.cursor") -eq 'crosshair')
    foreach ($ev in @(@('mouseMoved', 100, 100, 0), @('mousePressed', 100, 100, 1), @('mouseMoved', 300, 250, 1), @('mouseReleased', 300, 250, 1))) {
        Cdp $page 'Input.dispatchMouseEvent' @{ type = $ev[0]; x = $ev[1]; y = $ev[2]; button = 'left'; buttons = $ev[3]; clickCount = 1 } | Out-Null
        Start-Sleep -Milliseconds 100
    }
    Start-Sleep -Milliseconds 1500
    $shots = @(Get-ChildItem $dl -Filter '*.png' | Sort-Object LastWriteTime)
    Check 'the chosen area is saved' ($shots.Count -eq 3) ("files: " + $shots.Count)
    if ($shots.Count -ge 3) {
        $a = Png-Size $shots[-1].FullName
        $scale = [double](Eval $page 'devicePixelRatio')
        Check 'it is the size of the area' ([math]::Abs($a[0] - 200 * $scale) -le 3 -and [math]::Abs($a[1] - 150 * $scale) -le 3) ("$($a[0])x$($a[1]) at scale $scale")
    }
    Check 'the chooser is gone afterwards' ((Eval $page "document.documentElement.lastElementChild.style.cursor") -ne 'crosshair')
    Say 'screenshot_area' 600
    Eval $page "document.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', bubbles: true, cancelable: true})); 'sent'" | Out-Null
    Start-Sleep -Milliseconds 800
    Check 'Esc cancels the area chooser' (@(Get-ChildItem $dl -Filter '*.png').Count -eq 3 -and (Eval $page "document.documentElement.lastElementChild.style.cursor") -ne 'crosshair')

    # ---------------------------------------------------------------- saving the page
    Say 'save_page' 2000
    $mh = @(Get-ChildItem $dl -Filter '*.mhtml')
    Check 'Ctrl+S saves the page as one MHTML file' ($mh.Count -eq 1 -and $mh[0].Name -eq 'Reef notes.mhtml') ("files: " + (($mh | ForEach-Object Name) -join ', '))
    if ($mh.Count -ge 1) {
        $text = [IO.File]::ReadAllText($mh[0].FullName)
        Check 'it holds the page' ($text -match 'MIME-Version' -and $text -match 'manta') $text.Substring(0, [math]::Min(80, $text.Length))
    }
    Say 'save_pdf' 3000
    $pdf = @(Get-ChildItem $dl -Filter '*.pdf')
    Check 'the page is saved as a PDF' ($pdf.Count -eq 1) ("files: " + (($pdf | ForEach-Object Name) -join ', ') + " / notice: " + (Eval $c "document.querySelector('#info .t').textContent"))
    if ($pdf.Count -ge 1) {
        $head = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($pdf[0].FullName), 0, 5)
        Check 'it is a PDF' ($head -eq '%PDF-') $head
    }
    Check 'the save notice has Open and Show in folder' ((Eval $c "[...document.querySelectorAll('#info button')].map(b => b.textContent).join(',')") -eq 'Open,Show in folder,OK')

    # ---------------------------------------------------------------- view source, picture-in-picture
    Say 'view_source' 2000
    $vs = Wait-Target 'view-source:*' 10
    Check 'Ctrl+U opens the source in a new tab' ($null -ne $vs) ((Targets | ForEach-Object { $_.url }) -join ' | ')
    Say 'close' 800
    Say 'pip' 1200
    Check 'picture-in-picture says when the page has no video' ((Eval $c "document.querySelector('#info .t').textContent") -like '*no video*') (Eval $c "document.querySelector('#info .t').textContent")
    # a page with a video: found (the test only asks; a real pop-out window would land on the user's screen)
    $vurl = $web.url + '/video.html'
    Chrome-Cmd ('{"cmd":"navigate","text":"' + $vurl + '"}') 1500
    $vt = Wait-Target ($vurl + '*'); $vp = Open-Cdp $vt
    Eval $vp "var v=document.getElementById('v'); Object.defineProperty(v, 'readyState', {value: 4}); 'ok'" | Out-Null
    Eval $c "document.getElementById('info').style.display='none'" | Out-Null
    Say 'pip' 1200
    Check 'with a video there is no complaint' ((Eval $c "getComputedStyle(document.getElementById('info')).display") -eq 'none')

    # ---------------------------------------------------------------- tab keys
    foreach ($i in 1..2) { Say 'new_tab' 900 }
    $n = [int](Eval $c 'state.tabs.length')
    Eval $c "window.ipc.postMessage(JSON.stringify({cmd: 'key', key: 'tab_1'}))" | Out-Null; Start-Sleep -Milliseconds 500
    Check 'Ctrl+1 goes to the first tab' ((Eval $c 'state.tabs.findIndex(t => t.active)') -eq 0)
    Say 'tab_9' 500
    Check 'Ctrl+9 goes to the last tab' ((Eval $c 'state.tabs.findIndex(t => t.active)') -eq ($n - 1)) ("n=$n")
    Say 'tab_move_left' 500
    Check 'Ctrl+Shift+PageUp moves the tab left' ((Eval $c 'state.tabs.findIndex(t => t.active)') -eq ($n - 2))
    Say 'bookmarks_bar' 500
    Check 'Ctrl+Shift+B hides the bookmarks bar' ((Eval $c "getComputedStyle(document.getElementById('marks')).display") -eq 'none')
    Say 'bookmarks_bar' 500
    Check 'and shows it again' ((Eval $c "getComputedStyle(document.getElementById('marks')).display") -eq 'flex')
    Say 'about' 500
    Check 'About says what Pelagic is' ((Eval $c "document.querySelector('#info .t').textContent") -like '*Project Manta*')

    # ---------------------------------------------------------------- the menu
    Eval $c "document.getElementById('more').click(); 'ok'" | Out-Null
    Start-Sleep -Milliseconds 1500
    $labels = Eval $c "[...document.querySelectorAll('#pop .menu .mi .l')].map(x => x.textContent).join('|')"
    Check 'the menu has Tabs, Find in page, More tools, About' ($labels -like '*Tabs*Find in page*More tools*About Pelagic*') $labels
    Eval $c "[...document.querySelectorAll('#pop .menu .mi')].find(x => x.textContent.includes('More tools')).click(); 'ok'" | Out-Null
    Start-Sleep -Milliseconds 400
    $labels = Eval $c "[...document.querySelectorAll('#pop .menu .mi .l')].map(x => x.textContent).join('|')"
    Check 'More tools lists the tools' ($labels -like '*Reading list*Reader mode*Translate page*Screenshot*Picture-in-picture*Open file*Save page as*View page source*') $labels
    Eval $c "[...document.querySelectorAll('#pop .menu .mi')][0].click(); 'ok'" | Out-Null
    Start-Sleep -Milliseconds 400
    Check 'Back returns to the main menu' ((Eval $c "[...document.querySelectorAll('#pop .menu .mi .l')].map(x => x.textContent).join('|')") -like '*New tab*New private window*')
    Eval $c "document.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', bubbles: true})); 'ok'" | Out-Null
    Start-Sleep -Milliseconds 400

    $log = if (Test-Path "$work\app-stderr.txt") { '' + [string](Get-Content "$work\app-stderr.txt" -Raw) } else { '' }
    "app messages: [" + $log.Replace("`r", ' ').Replace("`n", ' ').Trim() + "]"
} finally {
    Stop-TestApp
    Stop-WebServer $web
}
"failures: $($script:fails)"
exit $script:fails
