$ErrorActionPreference = 'Continue'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class U {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, IntPtr e);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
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
    "IMG:$($n):" + [Convert]::ToBase64String($ms.ToArray())
}

New-Item -ItemType Directory -Force dl, shots | Out-Null
$from = '0.3.0'
curl.exe -sSL -o "dl/$from.zip" "https://github.com/svnday/rusterino/releases/download/rust-v$from/Rusterino.Portable.zip"
$app = "$env:USERPROFILE\Downloads\Real App\Rusterino.Portable"
Expand-Archive "dl/$from.zip" $app -Force
Remove-Item Env:CHATTERINO_LOG_TO_FILE -ErrorAction SilentlyContinue
$env:CHATTERINO_LOG_TO_FILE = "$pwd\shots\app.log"
$p = Start-Process "$app\rusterino.exe" -PassThru -WorkingDirectory $app
Start-Sleep 12
$p.Refresh()
$r = New-Object U+RECT
[U]::GetWindowRect($p.MainWindowHandle, [ref]$r) | Out-Null
"rect $($r.L) $($r.T) $($r.R) $($r.B)"
Shot 'start'
function Click($x, $y) { [U]::SetCursorPos($x, $y) | Out-Null; Start-Sleep -Milliseconds 300; [U]::mouse_event(2,0,0,0,[IntPtr]::Zero); Start-Sleep -Milliseconds 80; [U]::mouse_event(4,0,0,0,[IntPtr]::Zero); Start-Sleep -Milliseconds 700 }

Click 490 51
Shot 'popup'
$sw = [Diagnostics.Stopwatch]::StartNew()
function T($m) { "{0,6:n2}s {1}" -f $sw.Elapsed.TotalSeconds, $m }
foreach ($y in 130, 140, 150, 160, 170, 180, 190) { [U]::SetCursorPos(612, $y) | Out-Null; Start-Sleep -Milliseconds 60; [U]::mouse_event(2,0,0,0,[IntPtr]::Zero); Start-Sleep -Milliseconds 40; [U]::mouse_event(4,0,0,0,[IntPtr]::Zero); Start-Sleep -Milliseconds 60 }
Shot 'clicked'
$last = ''
while ($sw.Elapsed.TotalSeconds -lt 60) {
    $ps = Get-CimInstance Win32_Process -Filter "Name='rusterino.exe' or Name='powershell.exe'" | ForEach-Object { "$($_.ProcessId):$($_.Name)<$($_.ParentProcessId)" }
    $misc = Get-ChildItem "$app\Misc" -ErrorAction SilentlyContinue | ForEach-Object { "$($_.Name)=$($_.Length)" }
    $e = Get-Item "$app\rusterino.exe"
    $now = "procs[$($ps -join ' ')] exe=$($e.Length) $($e.LastWriteTime.ToString('HH:mm:ss')) misc[$($misc -join ' ')]"
    if ($now -ne $last) { T $now; $last = $now }
    Start-Sleep -Milliseconds 100
}
Get-CimInstance Win32_Process -Filter "Name='powershell.exe'" | ForEach-Object { $_.CommandLine }
Shot 'end'
"product version now: $((Get-Item "$app\rusterino.exe").VersionInfo.ProductVersion)"
if (Test-Path "$app\Misc\update-log.txt") { Get-Content "$app\Misc\update-log.txt" }
Get-Content shots/app.log | Select-Object -Last 30
Get-Process rusterino -ErrorAction SilentlyContinue | Stop-Process -Force
exit 0
