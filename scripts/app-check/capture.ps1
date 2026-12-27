# Saves the window of one process to a PNG. The kit driver has no screenshots on
# Windows, and PrintWindow also reaches the parts of a window that are off screen.
param([Parameter(Mandatory)][int]$ProcessId, [Parameter(Mandatory)][string]$Out)
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class Window {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window, IntPtr dc, uint flags);
}
'@
[void][Window]::SetProcessDPIAware()

$window = (Get-Process -Id $ProcessId).MainWindowHandle
if ($window -eq [IntPtr]::Zero) { throw "process $ProcessId has no window" }
$rect = New-Object Window+Rect
if (-not [Window]::GetWindowRect($window, [ref]$rect)) { throw 'no window rectangle' }

$bitmap = New-Object System.Drawing.Bitmap ($rect.Right - $rect.Left), ($rect.Bottom - $rect.Top)
$graphics = [System.Drawing.Graphics]::FromImage($bitmap)
$dc = $graphics.GetHdc()
# 2 is PW_RENDERFULLCONTENT: without it a Direct3D window comes out black.
$printed = [Window]::PrintWindow($window, $dc, 2)
$graphics.ReleaseHdc($dc)
if (-not $printed) { throw 'PrintWindow failed' }
$bitmap.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
$graphics.Dispose()
$bitmap.Dispose()
