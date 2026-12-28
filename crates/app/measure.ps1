# Measures the program as people get it: size, start to first painted frame, memory, idle processor time,
# loaded files.
#
#   powershell -File crates/app/measure.ps1 -Exe target/release/OxiMend.exe -Out out
#
# Out gets results.json, table.md and a picture of the window. The program really starts: it reads the PC
# and checks the internet. Run it where nobody works, because it looks at the screen.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [Parameter(Mandatory = $true)][string]$Out,
    [int]$Starts = 10,
    [int]$Rounds = 3,
    # Every read of the program ends after 15 seconds at most.
    [int]$SettleSec = 20,
    [int]$IdleSec = 60
)
$ErrorActionPreference = 'Stop'
if (-not [Environment]::Is64BitProcess) { throw 'Needs the 64-bit PowerShell to read the module list.' }
Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type -TypeDefinition @'
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
public static class Look {
    [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr window);
    [DllImport("gdi32.dll")] static extern uint GetPixel(IntPtr dc, int x, int y);
    [DllImport("kernel32.dll")] static extern bool QueryProcessCycleTime(IntPtr process, out ulong cycles);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string type, string title);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct Point { public int X, Y; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr window, ref Point point);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point point);

    public static ulong Cycles(Process p) { ulong c; QueryProcessCycleTime(p.Handle, out c); return c; }

    static bool Owns(Process p, IntPtr window) {
        uint owner;
        GetWindowThreadProcessId(window, out owner);
        return owner == p.Id;
    }

    // The window of this very process: another OxiMend may be open.
    static IntPtr Window(Process p) {
        var window = IntPtr.Zero;
        while ((window = FindWindowEx(IntPtr.Zero, window, null, "OxiMend")) != IntPtr.Zero && !Owns(p, window)) { }
        return window;
    }

    // The program whose window was last seen over the page. Empty when there was none.
    public static string Over = "";

    // From just before CreateProcess until the screen itself shows the colour of the page inside the window;
    // -1 if it never does. The loop does not sleep, because a sleep here lasts up to 16 ms.
    public static double Start(string exe, uint light, uint dark, int limitMs, out Process p) {
        var info = new ProcessStartInfo(exe);
        info.UseShellExecute = false;
        info.RedirectStandardError = true;
        var dc = GetDC(IntPtr.Zero);
        var clock = Stopwatch.StartNew();
        p = Process.Start(info);
        var over = IntPtr.Zero;
        Over = "";
        while (clock.ElapsedMilliseconds < limitMs) {
            var window = Window(p);
            if (window != IntPtr.Zero) {
                // On the bare left margin of the page.
                var at = new Point { X = 10, Y = 300 };
                // Another window may cover it, in the same colour.
                if (ClientToScreen(window, ref at)) {
                    var top = WindowFromPoint(at);
                    if (Owns(p, top)) {
                        var seen = GetPixel(dc, at.X, at.Y);
                        if (seen == light || seen == dark) return clock.Elapsed.TotalMilliseconds;
                        over = IntPtr.Zero;
                    } else over = top;
                }
            }
            if (p.HasExited) break;
        }
        if (over != IntPtr.Zero) {
            uint owner;
            GetWindowThreadProcessId(over, out owner);
            Over = "process " + owner;
            try { Over = Process.GetProcessById((int)owner).ProcessName; } catch (ArgumentException) { }
        }
        return -1;
    }
}
'@
# The page in the light theme, #F7F5F0, and in the dark one, #161616, as BGR.
$Light = 0xF0F5F7
$Dark = 0x161616
$Exe = (Resolve-Path -LiteralPath $Exe).Path
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Out = (Resolve-Path -LiteralPath $Out).Path

function Say([string]$text) { Write-Host ('[{0:HH:mm:ss}] {1}' -f (Get-Date), $text) }
function Stop-App($p) { if ($p -and -not $p.HasExited) { $p.Kill(); [void]$p.WaitForExit(10000) } }
function Get-Mb([double]$bytes) { [math]::Round($bytes / 1MB, 1) }
function Get-Spread($values, [int]$digits = 0) {
    $v = @($values | ForEach-Object { [double]$_ } | Sort-Object)
    if ($v.Count -eq 0) { return 'n/a' }
    $mid = [int][math]::Floor($v.Count / 2)
    $median = if ($v.Count % 2) { $v[$mid] } else { ($v[$mid - 1] + $v[$mid]) / 2 }
    '{0} ({1} to {2})' -f [math]::Round($median, $digits), [math]::Round($v[0], $digits), [math]::Round($v[-1], $digits)
}
function Save-Screen([string]$name, [int]$x, [int]$y, [int]$width, [int]$height) {
    $picture = New-Object Drawing.Bitmap $width, $height
    $pen = [Drawing.Graphics]::FromImage($picture)
    $pen.CopyFromScreen($x, $y, 0, 0, $picture.Size)
    $picture.Save((Join-Path $Out $name))
    $pen.Dispose(); $picture.Dispose()
}
function Start-App {
    # Programs of the runner open windows of their own, and one may lie over ours. That gets one more try.
    foreach ($try in 1, 2) {
        $p = $null
        $ms = [Look]::Start($Exe, $Light, $Dark, 20000, [ref]$p)
        if ($ms -ge 0) { return @{ process = $p; ms = [math]::Round($ms) } }
        $over = [Look]::Over
        $why = if ($p.HasExited) { "exit code $($p.ExitCode): " + $p.StandardError.ReadToEnd().Trim() }
        elseif ($over) { "no picture in 20 s, a window of $over lies over it" }
        else { 'no picture in 20 s' }
        $screen = [Windows.Forms.Screen]::PrimaryScreen.Bounds
        Save-Screen "no-picture-$try.png" $screen.X $screen.Y $screen.Width $screen.Height
        Stop-App $p
        Say $why
        if (-not $over) { break }
    }
    throw $why
}

$r = [ordered]@{ exe_bytes = (Get-Item -LiteralPath $Exe).Length; first_start_ms = $null; starts_ms = @(); idle = @(); modules = @() }
Say 'starts'
for ($i = 0; $i -le $Starts; $i++) {
    $one = Start-App
    # The first start reads the exe from the disk; it is kept apart from the spread.
    if ($i -eq 0) { $r.first_start_ms = $one.ms } else { $r.starts_ms += $one.ms }
    Stop-App $one.process
    Start-Sleep -Milliseconds 300
}
for ($n = 1; $n -le $Rounds; $n++) {
    Say "idle round $n of $Rounds"
    $p = (Start-App).process
    Start-Sleep -Seconds $SettleSec
    $p.Refresh()
    if ($n -eq 1) {
        $rect = New-Object Look+Rect
        [void][Look]::GetWindowRect($p.MainWindowHandle, [ref]$rect)
        Save-Screen 'window.png' $rect.Left $rect.Top ($rect.Right - $rect.Left) ($rect.Bottom - $rect.Top)
        $r.modules = @($p.Modules | ForEach-Object { $_.FileName } | Sort-Object)
    }
    $counter = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$($p.Id)"
    $m = [ordered]@{ private_mb = Get-Mb $p.PrivateMemorySize64; private_ws_mb = Get-Mb $counter.WorkingSetPrivate; ws_mb = Get-Mb $p.WorkingSet64; threads = $p.Threads.Count }
    $cpu = $p.TotalProcessorTime.TotalMilliseconds
    $cycles = [Look]::Cycles($p)
    Start-Sleep -Seconds $IdleSec
    $p.Refresh()
    $m.idle_cpu_ms = [math]::Round($p.TotalProcessorTime.TotalMilliseconds - $cpu, 1)
    $m.idle_mcycles = [math]::Round(([Look]::Cycles($p) - $cycles) / 1e6, 1)
    $r.idle += , $m
    Stop-App $p
}

$os = Get-CimInstance Win32_OperatingSystem
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
$machine = "$($os.Caption) $($os.Version), $($cpu.Name.Trim()), $([Environment]::ProcessorCount) logical processors, $([math]::Round($os.TotalVisibleMemorySize / 1MB, 1)) GB, image $env:ImageOS $env:ImageVersion"
$r.machine = $machine
$r | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $Out 'results.json') -Encoding UTF8

$foreign = @($r.modules | Where-Object { $_ -notlike "$env:windir\*" -and $_ -ne $Exe })
$t = @(
    "$machine. Median (lowest to highest), $Starts starts, $Rounds idle rounds of $IdleSec s.", '',
    '| Exe, MB | First start, ms | Start to painted, ms | Private bytes, MB | Private working set, MB | Working set, MB | Idle, ms of processor | Idle, million cycles | Files loaded | Outside Windows |',
    '|---|---|---|---|---|---|---|---|---|---|',
    ('| {0} | {1} | {2} | {3} | {4} | {5} | {6} | {7} | {8} | {9} |' -f (Get-Mb $r.exe_bytes), $r.first_start_ms, (Get-Spread $r.starts_ms), (Get-Spread $r.idle.private_mb 1), (Get-Spread $r.idle.private_ws_mb 1), (Get-Spread $r.idle.ws_mb 1), (Get-Spread $r.idle.idle_cpu_ms), (Get-Spread $r.idle.idle_mcycles 1), $r.modules.Count, $foreign.Count)
)
$t | Set-Content -LiteralPath (Join-Path $Out 'table.md') -Encoding UTF8
$t | Write-Host
if ($foreign.Count) { throw "Files from outside Windows: $foreign" }
