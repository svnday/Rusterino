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
    try { $g.CopyFromScreen(0, 0, 0, 0, $bmp.Size); $bmp.Save("$pwd\shots\$n.png") } catch { "shot failed: $_" }
}
$app = "$env:USERPROFILE\Downloads\Real App\Rusterino.Portable"
Expand-Archive dl/0.3.0.zip $app -Force
$env:CHATTERINO_LOG_TO_FILE = "$pwd\shots\app.log"
$p = Start-Process "$app\rusterino.exe" -PassThru
for ($i = 0; $i -lt 4; $i++) { Start-Sleep 5; Shot "start$i" }
$p.Refresh()
"alive: $(-not $p.HasExited) title: $($p.MainWindowTitle)"
$r = New-Object U+RECT
[U]::GetWindowRect($p.MainWindowHandle, [ref]$r) | Out-Null
"rect $($r.L) $($r.T) $($r.R) $($r.B)"
Get-ChildItem $app -Recurse -File | Select-Object FullName, Length | Format-Table -AutoSize | Out-String -Width 200
Get-Process rusterino -ErrorAction SilentlyContinue | Stop-Process -Force
exit 0
