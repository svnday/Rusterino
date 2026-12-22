$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force dl, shots | Out-Null
foreach ($v in '0.3.0', '0.4.0') {
    curl.exe -sSL -o "dl/$v.zip" "https://github.com/svnday/rusterino/releases/download/rust-v$v/Rusterino.Portable.zip"
}
$src = Get-Content -Raw crates/chatterino-session/src/updates.rs
$m = [regex]::Match($src, '(?s)const UPDATE_SCRIPT: &str = r#"(.*?)"#;')
$app = "$env:USERPROFILE\Downloads\Rusterino.Portable"
Expand-Archive dl/0.3.0.zip $app -Force
New-Item -ItemType Directory -Force "$app\Misc" | Out-Null
Copy-Item dl/0.4.0.zip "$app\Misc\update.zip"
[IO.File]::WriteAllText("$app\Misc\update.ps1", $m.Groups[1].Value)
Get-ChildItem $app -Recurse | Select-Object FullName, Length, LastWriteTime | Format-Table -AutoSize | Out-String -Width 200
"before: $((Get-FileHash "$app\rusterino.exe").Hash)"
"wanted: $(Expand-Archive dl/0.4.0.zip dl/040 -Force; (Get-FileHash dl/040/rusterino.exe).Hash)"
$sw = [Diagnostics.Stopwatch]::StartNew()
& powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File "$app\Misc\update.ps1" -ProcessId 999999 -Kind portable -File "$app\Misc\update.zip" -AppDir $app -Exe "$app\rusterino.exe" -Log "$app\Misc\update-log.txt"
"exit $LASTEXITCODE after $($sw.Elapsed)"
"after:  $((Get-FileHash "$app\rusterino.exe").Hash)"
if (Test-Path "$app\Misc\update-log.txt") { "LOG:"; Get-Content "$app\Misc\update-log.txt" } else { 'no log' }
Start-Sleep 5
Get-Process rusterino -ErrorAction SilentlyContinue | Format-Table Id, Path, MainWindowTitle
Get-Process rusterino -ErrorAction SilentlyContinue | Stop-Process -Force
exit 0
