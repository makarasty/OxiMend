# Measures the window: size, start to first painted frame, memory, idle processor time, loaded files.
#
#   powershell -File crates/app/measure.ps1 -Dir out -Out out
#
# Dir holds spike-<name>.exe, one or several to compare (.github/workflows/window.yml builds one). Out gets
# results.json, table.md and a picture of each window. It opens windows, so run it on a machine nobody uses.
# Only the window in front has a blinking caret: for the caret column put one exe in Dir.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Dir,
    [Parameter(Mandatory = $true)][string]$Out,
    [int]$Starts = 10,
    [int]$Rounds = 5,
    [int]$SettleSec = 10,
    [int]$IdleSec = 60
)
$ErrorActionPreference = 'Stop'
if (-not [Environment]::Is64BitProcess) { throw 'Needs the 64-bit PowerShell to read the module list.' }
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
public static class Look {
    [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr window);
    [DllImport("gdi32.dll")] static extern uint GetPixel(IntPtr dc, int x, int y);
    [DllImport("kernel32.dll")] static extern bool QueryProcessCycleTime(IntPtr process, out ulong cycles);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);

    public static uint Pixel(int x, int y) { return GetPixel(GetDC(IntPtr.Zero), x, y); }

    public static ulong Cycles(Process p) { ulong c; QueryProcessCycleTime(p.Handle, out c); return c; }

    // From just before CreateProcess until the screen itself shows the page colour; -1 if it never does.
    // The loop does not sleep, because a sleep here lasts up to 16 ms.
    public static double Start(string exe, string args, int x, int y, uint want, int limitMs, out Process p) {
        var info = new ProcessStartInfo(exe, args);
        info.UseShellExecute = false;
        info.RedirectStandardError = true;
        var dc = GetDC(IntPtr.Zero);
        var clock = Stopwatch.StartNew();
        p = Process.Start(info);
        while (clock.ElapsedMilliseconds < limitMs) {
            if (GetPixel(dc, x, y) == want) return clock.Elapsed.TotalMilliseconds;
            if (p.HasExited) break;
        }
        return -1;
    }
}
'@
# The spike opens at 60,60 and is 800 wide; this point is on its bare right margin. #F7F5F0 as BGR.
$X = 840; $Y = 300; $Page = 0xF0F5F7
$Dir = (Resolve-Path -LiteralPath $Dir).Path
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Out = (Resolve-Path -LiteralPath $Out).Path

function Say([string]$text) { Write-Host ('[{0:HH:mm:ss}] {1}' -f (Get-Date), $text) }
function Stop-Spike($p) { if ($p -and -not $p.HasExited) { $p.Kill(); [void]$p.WaitForExit(10000) } }
function Get-Mb([double]$bytes) { [math]::Round($bytes / 1MB, 1) }
function Get-Spread($values, [int]$digits = 0) {
    $v = @($values | Where-Object { $null -ne $_ } | ForEach-Object { [double]$_ } | Sort-Object)
    if ($v.Count -eq 0) { return 'n/a' }
    $mid = [int][math]::Floor($v.Count / 2)
    $median = if ($v.Count % 2) { $v[$mid] } else { ($v[$mid - 1] + $v[$mid]) / 2 }
    '{0} ({1} to {2})' -f [math]::Round($median, $digits), [math]::Round($v[0], $digits), [math]::Round($v[-1], $digits)
}
function Get-Memory($p) {
    $p.Refresh()
    $counter = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$($p.Id)"
    [ordered]@{ private_mb = Get-Mb $p.PrivateMemorySize64; private_ws_mb = Get-Mb $counter.WorkingSetPrivate; ws_mb = Get-Mb $p.WorkingSet64; threads = $p.Threads.Count }
}

if ([Look]::Pixel($X, $Y) -eq $Page) { throw 'The desktop already has the colour of the page.' }
if ([Look]::Pixel($X, $Y) -eq [uint32]::MaxValue) { throw 'There is no desktop to look at.' }

$found = @(Get-ChildItem -LiteralPath $Dir -Filter 'spike-*.exe' | Sort-Object Length)
if ($found.Count -eq 0) { throw "No spike-*.exe in $Dir" }
$results = @()
foreach ($exe in $found) {
    $name = $exe.BaseName.Substring(6)
    Say "$name starts"
    $r = [ordered]@{ name = $name; exe_bytes = $exe.Length; error = $null; starts_ms = @(); idle = @(); modules = @() }
    for ($i = 0; $i -le $Starts; $i++) {
        $p = $null
        $ms = [Look]::Start($exe.FullName, '', $X, $Y, $Page, 20000, [ref]$p)
        if ($ms -lt 0) {
            $r.error = if ($p.HasExited) { "exit code $($p.ExitCode): " + $p.StandardError.ReadToEnd().Trim() } else { 'no picture in 20 s' }
            Stop-Spike $p
            Say "$name failed: $($r.error)"
            break
        }
        # The first start reads the exe from the disk; it is kept apart from the spread.
        if ($i -eq 0) { $r.first_start_ms = [math]::Round($ms) } else { $r.starts_ms += [math]::Round($ms) }
        if ($i -eq $Starts) {
            Start-Sleep -Seconds 2
            $p.Refresh()
            $rect = New-Object Look+Rect
            [void][Look]::GetWindowRect($p.MainWindowHandle, [ref]$rect)
            $picture = New-Object Drawing.Bitmap ($rect.Right - $rect.Left), ($rect.Bottom - $rect.Top)
            $pen = [Drawing.Graphics]::FromImage($picture)
            $pen.CopyFromScreen($rect.Left, $rect.Top, 0, 0, $picture.Size)
            $picture.Save((Join-Path $Out "spike-$name.png"))
            $pen.Dispose(); $picture.Dispose()
            $r.modules = @($p.Modules | ForEach-Object { $_.FileName } | Sort-Object)
        }
        Stop-Spike $p
        Start-Sleep -Milliseconds 300
    }
    $results += , $r
}

# Idle windows do not disturb each other, so every renderer idles through the same minute.
$alive = @($results | Where-Object { -not $_.error })
foreach ($typing in $false, $true) {
    $count = if ($typing) { 1 } else { $Rounds }
    for ($n = 1; $n -le $count; $n++) {
        Say "idle round $n of $count, caret in the field: $typing"
        $running = @()
        foreach ($r in $alive) {
            $p = Start-Process -FilePath (Join-Path $Dir "spike-$($r.name).exe") -ArgumentList $(if ($typing) { '--typing' } else { '--still' }) -PassThru
            [void]$p.Handle
            $running += , @{ r = $r; p = $p }
        }
        Start-Sleep -Seconds $SettleSec
        foreach ($one in $running) {
            $one.memory = Get-Memory $one.p
            $one.cpu = $one.p.TotalProcessorTime.TotalMilliseconds
            $one.cycles = [Look]::Cycles($one.p)
            $one.clock = [Diagnostics.Stopwatch]::StartNew()
        }
        Start-Sleep -Seconds $IdleSec
        foreach ($one in $running) {
            $one.p.Refresh()
            $m = $one.memory
            $m.caret = $typing
            $m.idle_cpu_ms = [math]::Round($one.p.TotalProcessorTime.TotalMilliseconds - $one.cpu, 1)
            $m.idle_mcycles = [math]::Round(([Look]::Cycles($one.p) - $one.cycles) / 1e6, 1)
            $m.idle_s = [math]::Round($one.clock.Elapsed.TotalSeconds, 1)
            $m.private_after_mb = Get-Mb $one.p.PrivateMemorySize64
            $one.r.idle += , $m
            Stop-Spike $one.p
        }
    }
}

$os = Get-CimInstance Win32_OperatingSystem
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
$machine = [ordered]@{
    image = "$env:ImageOS $env:ImageVersion"; windows = "$($os.Caption) $($os.Version)"; cpu = $cpu.Name.Trim(); logical_processors = [Environment]::ProcessorCount
    ram_gb = [math]::Round($os.TotalVisibleMemorySize / 1MB, 1); display = (Get-CimInstance Win32_VideoController | ForEach-Object { $_.Name }) -join ', '; date = (Get-Date -Format 'yyyy-MM-dd')
}
@{ machine = $machine; results = $results } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $Out 'results.json') -Encoding UTF8

$t = @("$($machine.windows), $($machine.cpu), $($machine.logical_processors) logical processors, $($machine.ram_gb) GB, display: $($machine.display), image $($machine.image). Median (lowest to highest), $Starts starts, $Rounds idle minutes.", '')
$t += '| Renderer | Exe, MB | First start, ms | Start to painted, ms | Private bytes, MB | Private working set, MB | Idle minute, ms of processor | Idle minute, million cycles | The same with a caret, ms / million cycles | Files loaded | Outside Windows |'
$t += '|---|---|---|---|---|---|---|---|---|---|---|'
foreach ($r in $results) {
    if ($r.error) { $t += "| $($r.name) | $(Get-Mb $r.exe_bytes) | $($r.error -replace '\s+', ' ' -replace '\|', '/') | | | | | | | | |"; continue }
    $still = @($r.idle | Where-Object { -not $_.caret }); $caret = @($r.idle | Where-Object { $_.caret })
    $foreign = @($r.modules | Where-Object { $_ -notlike "$env:windir\*" -and $_ -notlike '*\spike-*.exe' })
    $t += '| {0} | {1} | {2} | {3} | {4} | {5} | {6} | {7} | {8} / {9} | {10} | {11} |' -f $r.name, (Get-Mb $r.exe_bytes), $r.first_start_ms, (Get-Spread $r.starts_ms), (Get-Spread $still.private_mb 1), (Get-Spread $still.private_ws_mb 1), (Get-Spread $still.idle_cpu_ms), (Get-Spread $still.idle_mcycles 1), (Get-Spread $caret.idle_cpu_ms), (Get-Spread $caret.idle_mcycles 1), $r.modules.Count, $foreign.Count
}
$t | Set-Content -LiteralPath (Join-Path $Out 'table.md') -Encoding UTF8
$t | Write-Host
if ($alive.Count -eq 0) { throw 'No window opened.' }
