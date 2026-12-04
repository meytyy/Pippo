# Memory of Pippo and all its child processes (WebView2 etc.), as Task Manager's
# "Memory" column shows it (private working set), in a few scenarios.
#
#   pwsh scripts/measure-ram.ps1 -Exe C:\path\pippo.exe -Label "v0.1.1" [-Summary $env:GITHUB_STEP_SUMMARY]
#
# Scenarios: idle in the tray (no window), settings window open (second launch ->
# single-instance opens settings), and after the settings window is closed.
param(
  [Parameter(Mandatory)] [string] $Exe,
  [string] $Label = "pippo",
  [string] $Summary = ""
)
$ErrorActionPreference = "Stop"

# Settings that skip onboarding, so the idle scenario has no window.
$cfg = Join-Path $env:APPDATA "app.pippo.voice"
New-Item -ItemType Directory -Force $cfg | Out-Null
@{ onboardingDone = $true; autostart = $false; sounds = $false } | ConvertTo-Json | Set-Content (Join-Path $cfg "settings.json")

function Get-Tree([int] $root) {
  $all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name
  $ids = [System.Collections.Generic.List[int]]::new(); $ids.Add($root)
  for ($i = 0; $i -lt $ids.Count; $i++) {
    foreach ($p in $all) { if ($p.ParentProcessId -eq $ids[$i] -and -not $ids.Contains([int]$p.ProcessId)) { $ids.Add([int]$p.ProcessId) } }
  }
  $perf = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process | Where-Object { $ids.Contains([int]$_.IDProcess) }
  $perf | ForEach-Object {
    [pscustomobject]@{
      Name = $_.Name -replace '#\d+$', ''
      Pid = $_.IDProcess
      PrivateMB = [math]::Round($_.WorkingSetPrivate / 1MB, 1)
      WorkingSetMB = [math]::Round($_.WorkingSet / 1MB, 1)
    }
  }
}

$rows = @()
function Measure-Scenario([string] $name, [int] $root) {
  $tree = @(Get-Tree $root)
  $tree | Sort-Object PrivateMB -Descending | Format-Table -AutoSize | Out-String | Write-Host
  $total = ($tree | Measure-Object PrivateMB -Sum).Sum
  $main = ($tree | Where-Object Pid -eq $root | Measure-Object PrivateMB -Sum).Sum
  $wv = ($tree | Where-Object Name -like "msedgewebview2*" | Measure-Object PrivateMB -Sum).Sum
  $n = ($tree | Where-Object Name -like "msedgewebview2*").Count
  Write-Host ("{0}: total {1} MB = pippo {2} MB + WebView2 {3} MB ({4} processes)" -f $name, $total, $main, $wv, $n)
  $script:rows += "| $Label | $name | **$total MB** | $main MB | $wv MB ($n proc.) |"
}

$p = Start-Process -FilePath $Exe -PassThru
Start-Sleep -Seconds 20
Measure-Scenario "idle (tray, no window)" $p.Id

# The hotkey (Ctrl+Shift+Space, the Windows default) shows the recording overlay; a CI runner has no microphone,
# so it switches to the error state (with its message). Screenshot it.
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class K {
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  public static void Hotkey() { keybd_event(0x11,0,0,UIntPtr.Zero); keybd_event(0x10,0,0,UIntPtr.Zero); keybd_event(0x20,0,0,UIntPtr.Zero); keybd_event(0x20,0,2,UIntPtr.Zero); keybd_event(0x10,0,2,UIntPtr.Zero); keybd_event(0x11,0,2,UIntPtr.Zero); }
}
"@
[K]::Hotkey()
Start-Sleep -Milliseconds 900
$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
New-Item -ItemType Directory -Force screenshots | Out-Null
$bmp.Save((Join-Path (Resolve-Path screenshots) "overlay-$Label.png"))
Measure-Scenario "overlay on screen" $p.Id
Start-Sleep -Seconds 4

# Second launch: the single-instance plugin opens the settings window in the first.
Start-Process -FilePath $Exe | Out-Null
Start-Sleep -Seconds 12
Measure-Scenario "settings open" $p.Id

# Close the settings window (WM_CLOSE to the visible top-level window of the process).
Add-Type @"
using System; using System.Runtime.InteropServices; using System.Text;
public static class W {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern IntPtr PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  public static int CloseVisible(uint target) {
    int n = 0;
    EnumWindows((h, l) => { uint pid; GetWindowThreadProcessId(h, out pid);
      if (pid == target && IsWindowVisible(h)) { var sb = new StringBuilder(256); GetWindowText(h, sb, 256);
        if (sb.ToString() == "Pippo") { PostMessage(h, 0x0010, IntPtr.Zero, IntPtr.Zero); n++; } }
      return true; }, IntPtr.Zero);
    return n;
  }
}
"@
$closed = [W]::CloseVisible([uint32]$p.Id)
Write-Host "closed $closed window(s)"
Start-Sleep -Seconds 10
Measure-Scenario "settings closed" $p.Id

Stop-Process -Id $p.Id -Force
Get-Process msedgewebview2 -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

if ($Summary) {
  $out = @("| build | scenario | total | pippo.exe | WebView2 |", "|---|---|---|---|---|") + $rows
  ($out -join "`n") + "`n" | Add-Content $Summary
}
