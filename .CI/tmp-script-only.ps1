param([string]$Case)
$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force dl | Out-Null
foreach ($v in '0.3.0', '0.4.0') {
    curl.exe -sSL -o "dl/$v.zip" "https://github.com/svnday/rusterino/releases/download/rust-v$v/Rusterino.Portable.zip"
}
$ref = if ($Case -eq 'old-script') { 'rust-v0.1.3' } else { 'rust-v0.4.0' }
$src = curl.exe -sSL "https://raw.githubusercontent.com/svnday/rusterino/$ref/crates/chatterino-session/src/updates.rs" | Out-String
$m = [regex]::Match($src, '(?s)const UPDATE_SCRIPT: &str = r#"(.*?)"#;')
$app = "$env:USERPROFILE\Downloads\Rusterino.Portable"
if ($Case -eq 'brackets') { $app = "$env:USERPROFILE\Downloads\[apps] Rusterino" }
if ($Case -eq 'unicode') { $app = "$env:USERPROFILE\Downloads\Jörg's 日本 & co" }
[IO.Compression.ZipFile]::ExtractToDirectory("$pwd\dl\0.3.0.zip", $app)
[IO.Directory]::CreateDirectory("$app\Misc") | Out-Null
Copy-Item dl/0.4.0.zip -Destination "dl/update.zip"
[IO.File]::Copy("$pwd\dl\0.4.0.zip", "$app\Misc\update.zip")
[IO.File]::WriteAllText("$app\Misc\update.ps1", $m.Groups[1].Value)
$exe = "$app\rusterino.exe"
if ($Case -eq 'renamed') { [IO.File]::Move($exe, "$app\Rusterino Portable.exe"); $exe = "$app\Rusterino Portable.exe" }
function Hash($f) { if ([IO.File]::Exists($f)) { (Get-FileHash -LiteralPath $f).Hash.Substring(0,12) } else { 'missing' } }
$before = Hash $exe
[IO.Compression.ZipFile]::ExtractToDirectory("$pwd\dl\0.4.0.zip", "$pwd\dl\040")
$want = Hash "$pwd\dl\040\rusterino.exe"
if ($Case -eq 'relaunch') {
    # Somebody opens the app again while nothing seems to happen.
    Start-Job -ArgumentList $exe { param($e) foreach ($i in 1..8) { Start-Sleep -Milliseconds 700; try { Start-Process $e -ErrorAction Stop; "relaunch $i ok" } catch { "relaunch $i $_" } } } | Out-Null
}
$sw = [Diagnostics.Stopwatch]::StartNew()
$q = @('-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-WindowStyle','Hidden','-File',"$app\Misc\update.ps1",'-ProcessId','999999','-Kind','portable','-File',"$app\Misc\update.zip",'-AppDir',$app,'-Exe',$exe,'-Log',"$app\Misc\update-log.txt")
& powershell.exe @q
"[$Case] exit $LASTEXITCODE after $($sw.Elapsed)"
"[$Case] before $before wanted $want after $(Hash $exe) -> $(if ((Hash $exe) -eq $want) { 'UPDATED' } else { 'NOT UPDATED' })"
$log = "$app\Misc\update-log.txt"
if ([IO.File]::Exists($log)) { "[$Case] LOG: " + [IO.File]::ReadAllText($log) } else { "[$Case] no log" }
Start-Sleep 4
Get-Process | Where-Object Name -like 'rusterino*' | ForEach-Object { "[$Case] running $($_.Path) $($_.MainWindowTitle)" }
Get-Job | Receive-Job
Get-Process | Where-Object Name -like 'rusterino*' | Stop-Process -Force
exit 0
