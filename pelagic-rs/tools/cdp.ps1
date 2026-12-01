# Dev helper: talk to a running Pelagic (Rust) started with
#   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333
# Usage: cdp.ps1 -Match <url substring> -Eval "<js>"            -> prints the JSON result
#        cdp.ps1 -Match <url substring> -Shot <file.png>         -> saves a screenshot of that webview
param([string]$Match = "", [string]$Eval = "", [string]$Shot = "", [int]$Port = 9333)
try { $targets = Invoke-RestMethod "http://127.0.0.1:$Port/json" } catch { $targets = Invoke-RestMethod "http://localhost:$Port/json" }  # WebView2 sometimes listens on ::1 only
$t = $targets | Where-Object { $_.type -eq "page" -and ($_.url -like "*$Match*" -or $_.title -like "*$Match*") } | Select-Object -First 1
if (-not $t) { Write-Output "no target matching '$Match'"; exit 1 }
$ws = New-Object System.Net.WebSockets.ClientWebSocket
$ws.ConnectAsync([Uri]$t.webSocketDebuggerUrl, [Threading.CancellationToken]::None).Wait()
function Send-Cdp($method, $params) {
  $msg = @{ id = 1; method = $method; params = $params } | ConvertTo-Json -Depth 10 -Compress
  $bytes = [Text.Encoding]::UTF8.GetBytes($msg)
  $ws.SendAsync([ArraySegment[byte]]::new($bytes), 'Text', $true, [Threading.CancellationToken]::None).Wait()
  $buf = New-Object byte[] 1048576; $sb = New-Object Text.StringBuilder
  while ($true) {
    $r = $ws.ReceiveAsync([ArraySegment[byte]]::new($buf), [Threading.CancellationToken]::None).Result
    [void]$sb.Append([Text.Encoding]::UTF8.GetString($buf, 0, $r.Count))
    if ($r.EndOfMessage) { $o = $sb.ToString() | ConvertFrom-Json; if ($o.id -eq 1) { return $o }; $sb.Clear() | Out-Null }
  }
}
if ($Shot) {
  $r = Send-Cdp "Page.captureScreenshot" @{ format = "png" }
  [IO.File]::WriteAllBytes($Shot, [Convert]::FromBase64String($r.result.data)); Write-Output "saved $Shot"
} else {
  $r = Send-Cdp "Runtime.evaluate" @{ expression = $Eval; returnByValue = $true; awaitPromise = $true }
  $r.result.result.value | ConvertTo-Json -Depth 6 -Compress
}
