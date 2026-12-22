param([string]$Case)
$ErrorActionPreference = 'Continue'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, System.IO.Compression.FileSystem
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class U {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, IntPtr e);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  public struct RECT { public int L, T, R, B; }
}
'@
function Shot($n) {
    $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen(0, 0, 0, 0, $bmp.Size)
    $ms = New-Object IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Jpeg)
    Write-Host ("IMG:$Case-$($n):" + [Convert]::ToBase64String($ms.ToArray()))
}
function Click($x, $y) { [U]::SetCursorPos($x, $y) | Out-Null; Start-Sleep -Milliseconds 120; [U]::mouse_event(2,0,0,0,[IntPtr]::Zero); Start-Sleep -Milliseconds 60; [U]::mouse_event(4,0,0,0,[IntPtr]::Zero); Start-Sleep -Milliseconds 120 }
function Hash($f) { if ([IO.File]::Exists($f)) { (Get-FileHash -LiteralPath $f).Hash.Substring(0,10) } else { 'missing' } }
$sw = [Diagnostics.Stopwatch]::StartNew()
function Say($m) { Write-Host ("[$Case] {0,5:n1}s {1}" -f $sw.Elapsed.TotalSeconds, $m) }

# "New" is this build with a few more bytes, so its files differ.
$built = "$pwd\built\rusterino.exe"
New-Item -ItemType Directory -Force www, new | Out-Null
Copy-Item $built new\rusterino.exe
$fs = [IO.File]::OpenWrite("$pwd\new\rusterino.exe"); $fs.Seek(0, 'End') | Out-Null; $fs.Write([byte[]](1..64), 0, 64); $fs.Close()
Set-Content new\modes "nightly`r`nportable"; Copy-Item LICENSE new\LICENSE.txt
Compress-Archive -Path new\* -DestinationPath www\portable.zip
$want = Hash "$pwd\new\rusterino.exe"
$installer = 'http://127.0.0.1:8000/installer.exe'
$app = "$env:USERPROFILE\Downloads\Rusterino.Portable"
$name = 'rusterino.exe'
$modes = "nightly`r`nportable"
switch ($Case) {
    'renamed' { $name = 'My Chat.exe' }
    'exe-only' { $app = "$env:USERPROFILE\Desktop\only"; $modes = $null }
    'in-zip' { $app = "$env:TEMP\0b1c_Rusterino.Portable.zip.123"; $modes = $null }
    { $_ -like 'installer-space*' } {
        curl.exe -sSL -o www\installer.exe https://github.com/svnday/rusterino/releases/download/nightly/Rusterino.Nightly.Installer.exe
        Start-Process www\installer.exe -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/CURRENTUSER' -Wait
        $app = "$env:LOCALAPPDATA\Programs\Rusterino"; $modes = 'nightly'
        $want = Hash "$app\rusterino.exe"
        # C:\t\John can't be created as a file, like C:\Users\John for a user.
        New-Item -ItemType Directory -Force C:\t\John, 'C:\t\John Doe\Roaming' | Out-Null
        $env:APPDATA = 'C:\t\John Doe\Roaming'
    }
    'installer' {
        curl.exe -sSL -o www\installer.exe https://github.com/svnday/rusterino/releases/download/nightly/Rusterino.Nightly.Installer.exe
        Start-Process www\installer.exe -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES' -Wait
        $app = "$env:ProgramFiles\Rusterino"; $modes = 'nightly'
        $want = Hash "$app\rusterino.exe"
    }
}
[IO.Directory]::CreateDirectory($app) | Out-Null
$exe = "$app\$name"
[IO.File]::Copy($built, $exe, $true)
if ($Case -eq 'from-0.4.0') {
    curl.exe -sSL -o old.zip https://github.com/svnday/rusterino/releases/download/rust-v0.4.0/Rusterino.Portable.zip
    Expand-Archive old.zip $app -Force
}
elseif ($Case -eq 'installer-space-old') {
    curl.exe -sSL -o old.zip https://github.com/svnday/rusterino/releases/download/rust-v0.4.0/Rusterino.Portable.zip
    Expand-Archive old.zip old -Force; Copy-Item old\rusterino.exe $exe -Force; Set-Content "$app\modes" 'x'
}
elseif ($modes) { Set-Content "$app\modes" $modes; Copy-Item LICENSE "$app\LICENSE.txt" }
@{ version = '9.9.9'; commit = 'f' * 40; commit_time = 1900000000; nightly = $false; installer_url = $installer; portable_url = 'http://127.0.0.1:8000/portable.zip' } | ConvertTo-Json | Set-Content www\update.json
$server = Start-Process python -ArgumentList '-m', 'http.server', '8000', '--bind', '127.0.0.1', '--directory', 'www' -PassThru -WindowStyle Hidden
foreach ($i in 1..100) { try { Invoke-WebRequest http://127.0.0.1:8000/update.json -UseBasicParsing | Out-Null; break } catch { Start-Sleep -Milliseconds 200 } }
$env:CHATTERINO_UPDATE_INFO_URL = 'http://127.0.0.1:8000/update.json'
if ($Case -like 'egui*') { $env:CHATTERINO_RENDERER = 'egui' }
Say "folder: $((Get-ChildItem $app -File).Name -join ' ')"
Say "before $(Hash $exe) want $want in $app"
if ($Case -eq 'no-access') {
    # The app may use its data folders but not add or change files beside the exe.
    foreach ($d in 'Settings','Cache','Logs','Misc','ProfileAvatars\twitch','Plugins','Themes','Crashes','Dictionaries') { [IO.Directory]::CreateDirectory("$app\$d") | Out-Null }
    icacls $app /deny "$($env:USERNAME):(WD,AD,DC)" | Out-Null
}
$p = Start-Process $exe -PassThru -WorkingDirectory $app
Start-Sleep 10
$p.Refresh(); $r = New-Object U+RECT; [U]::GetWindowRect($p.MainWindowHandle, [ref]$r) | Out-Null
Say "window '$($p.MainWindowTitle)' $($r.L) $($r.T) $($r.R) $($r.B)"
Shot 'start'
$iconX = if ($Case -like 'egui*') { $r.L + 237 } else { 490 }
Click $iconX ($r.T + 15)
Start-Sleep -Milliseconds 600
Shot 'popup'
if ($Case -ne 'in-zip') {
    if ($Case -like 'egui*') { foreach ($y in 60, 68, 76, 84, 92, 100, 108, 116, 124) { Click ($r.L + 28) ($r.T + $y) } }
    else { Click 607 200 }
}
Say 'clicked Install'
if ($Case -like 'egui*' -or $Case -eq 'no-access') { Start-Sleep -Milliseconds 300; Shot 'clicked' }
if ($Case -eq 'relaunch') { foreach ($i in 1..6) { Start-Process $exe -WorkingDirectory $app; Start-Sleep -Milliseconds 350 } }
$last = ''
$until = $sw.Elapsed.TotalSeconds + $(if ($Case -like 'installer*') { 45 } else { 22 })
while ($sw.Elapsed.TotalSeconds -lt $until) {
    $ps = Get-CimInstance Win32_Process -Filter "Name like '%rusterino%' or Name='powershell.exe' or Name='My Chat.exe'" | ForEach-Object { "$($_.ProcessId):$($_.Name)<$($_.ParentProcessId)" }
    $files = Get-ChildItem $app -File -ErrorAction SilentlyContinue | ForEach-Object { "$($_.Name)=$($_.Length)" }
    $now = "procs[$($ps -join ' ')] files[$($files -join ' ')]"
    if ($now -ne $last) { Say $now; $last = $now }
    Start-Sleep -Milliseconds 50
}
Shot 'end'
if ($Case -eq 'no-access' -or $Case -eq 'installer-space-old') { Click 490 ($r.T + 15); Start-Sleep -Milliseconds 600; Shot 'error' }
Say "after $(Hash $exe) -> $(if ((Hash $exe) -eq $want) { 'UPDATED' } else { 'NOT UPDATED' })"
$misc = if ($modes -and $Case -notlike 'installer*') { "$app\Misc" } else { "$env:APPDATA\Rusterino\Misc" }
Say "misc: $((Get-ChildItem $misc -ErrorAction SilentlyContinue).Name -join ' ')"
if ($Case -like 'installer*') { Say "misc in $misc; C:\t: $((Get-ChildItem C:\t -Recurse -Depth 1 -ErrorAction SilentlyContinue).FullName -join ' ')" }
if (Test-Path "$misc\update-log.txt") { Say "LOG $(Get-Content -Raw "$misc\update-log.txt")" }
if ($Case -eq 'relaunch') {
    Get-Process | Where-Object Name -like '*rusterino*' | Stop-Process -Force
    Start-Sleep 1
    Start-Process $exe -WorkingDirectory $app; Start-Sleep 6
    Say "opened again: files $((Get-ChildItem $app -File).Name -join ' ')"
}
Get-Process | Where-Object { $_.Name -like '*rusterino*' -or $_.Name -eq 'My Chat' } | ForEach-Object { Say "running $($_.Path) '$($_.MainWindowTitle)'"; $_ | Stop-Process -Force }
Stop-Process $server.Id -Force -ErrorAction SilentlyContinue
exit 0
