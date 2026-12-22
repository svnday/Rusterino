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
Click ($r.L + 200) ($r.T + 300)
Shot 'after-click'
Get-Content shots/app.log | Select-Object -Last 30
Get-Process rusterino -ErrorAction SilentlyContinue | Stop-Process -Force
exit 0
