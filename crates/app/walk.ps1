# Walks through the real program as a person would. By default: a dead proxy is set, the window offers to turn
# it off, the internet comes back, and the change is undone again; then a few questions are asked without a model. The
# other scenarios close it, kill it, take the network away and so on; compat.yml runs them all but 'russian' and
# 'model', which engine.yml runs. They change settings of the user and of
# Windows, so this runs only on a machine that is thrown away.
#
#   powershell -File crates/app/walk.ps1 -Exe target/release/OxiMend.exe
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [ValidateSet('proxy', 'keyboard', 'close-check', 'close-change', 'two', 'scale', 'russian', 'offline', 'cut-restart', 'ask', 'model')]
    [string[]]$Scenario = @('proxy', 'ask'),
    # A folder for a picture of the screen at every step and for the table of results.
    [string]$Pictures
)
$ErrorActionPreference = 'Stop'
if (-not $env:CI -or $env:OXIMEND_DISPOSABLE -ne '1') { throw 'Only for a disposable machine.' }
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms, System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class Pc {
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct Mode {
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string Device;
        public short Spec, Driver, Size, Extra;
        public int Fields, X, Y, Orientation, Output;
        public short Color, Duplex, YResolution, TrueType, Collate;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string Form;
        public short LogPixels;
        public int Bits, Width, Height, Flags, Frequency, IcmMethod, IcmIntent, Media, Dither, Reserved1, Reserved2, PanningWidth, PanningHeight;
    }
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern bool EnumDisplaySettingsW(string device, int number, ref Mode mode);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int ChangeDisplaySettingsW(ref Mode mode, int flags);

    [StructLayout(LayoutKind.Sequential)] struct Point { public int X, Y; }
    [DllImport("user32.dll")] static extern System.IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(System.IntPtr window, out uint process);

    // The program whose window is there.
    public static int At(int x, int y) {
        uint process;
        GetWindowThreadProcessId(WindowFromPoint(new Point { X = x, Y = y }), out process);
        return (int)process;
    }
    [DllImport("wininet.dll", SetLastError = true)] static extern bool InternetSetOptionW(System.IntPtr internet, int option, System.IntPtr buffer, int length);

    // INTERNET_OPTION_SETTINGS_CHANGED and INTERNET_OPTION_REFRESH, as the settings page of Windows does it.
    public static void TellProxy() {
        InternetSetOptionW(System.IntPtr.Zero, 39, System.IntPtr.Zero, 0);
        InternetSetOptionW(System.IntPtr.Zero, 37, System.IntPtr.Zero, 0);
    }
    [DllImport("user32.dll")] static extern bool PostMessageW(System.IntPtr window, uint message, System.IntPtr number, System.IntPtr more);

    // TDM_CLICK_BUTTON with `APPLY` of dialog.rs. The accessibility tree of .NET shows this button as a pane.
    public static void Agree(System.IntPtr dialog) { PostMessageW(dialog, 0x466, (System.IntPtr)100, System.IntPtr.Zero); }

    // Windows PowerShell needs longer for one look than the adapter is off.
    public static bool KillWhileOff(string adapter, System.Diagnostics.Process[] programs) {
        var clock = System.Diagnostics.Stopwatch.StartNew();
        bool off = false;
        while (!off && clock.ElapsedMilliseconds < 3000) {
            off = true;
            try {
                foreach (var card in System.Net.NetworkInformation.NetworkInterface.GetAllNetworkInterfaces())
                    if (card.Name == adapter && card.OperationalStatus == System.Net.NetworkInformation.OperationalStatus.Up) off = false;
            }
            // The list cannot be read while it changes.
            catch (System.Net.NetworkInformation.NetworkInformationException) { }
        }
        foreach (var program in programs) program.Kill();
        return off;
    }
    public static int SetScreen(int width, int height) {
        var mode = new Mode();
        mode.Size = (short)Marshal.SizeOf(mode);
        EnumDisplaySettingsW(null, -1, ref mode);
        mode.Width = width;
        mode.Height = height;
        mode.Fields = 0x180000;
        return ChangeDisplaySettingsW(ref mode, 0);
    }
}
'@
$Exe = (Resolve-Path -LiteralPath $Exe).Path
$Settings = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings'
$Tree = [Windows.Automation.TreeScope]::Descendants
$All = [Windows.Automation.Condition]::TrueCondition
$Dead = '127.0.0.1:9' # Nothing listens at the discard port.
$script:Apps = @()
$script:Shot = 0
$script:Now = ''
if ($Pictures) { New-Item -ItemType Directory -Force -Path $Pictures | Out-Null; $Pictures = (Resolve-Path -LiteralPath $Pictures).Path }

# The texts of the window by their keys, and those of its markup by the English text.
function Read-Words([string]$language) {
    $words = @{}
    foreach ($line in Get-Content -Encoding UTF8 -LiteralPath "$PSScriptRoot/lang/window.$language.txt") {
        $key, $text = $line -split '\|', 2
        $words[$key] = $text
    }
    $id = $null
    foreach ($line in Get-Content -Encoding UTF8 -LiteralPath "$PSScriptRoot/lang/ru/LC_MESSAGES/mend-app.po") {
        if ($line -match '^msgid "(.+)"$') { $id = $Matches[1]; $words[$id] = $id }
        elseif ($id -and $language -eq 'ru' -and $line -match '^msgstr "(.+)"$') { $words[$id] = $Matches[1] }
    }
    $words
}
$Words = Read-Words 'en'
function Get-Word([string]$key) { if ($Words[$key]) { $Words[$key] } else { throw "No text '$key'" } }

function Say([string]$text) { Write-Host ('[{0:HH:mm:ss.f}] {1}: {2}' -f (Get-Date), $script:Now, $text) }
function Save-Picture([string]$name) {
    if (-not $Pictures) { return }
    $script:Shot++
    $screen = [Windows.Forms.SystemInformation]::VirtualScreen
    $picture = New-Object Drawing.Bitmap $screen.Width, $screen.Height
    $pen = [Drawing.Graphics]::FromImage($picture)
    $pen.CopyFromScreen(0, 0, 0, 0, $picture.Size)
    $picture.Save((Join-Path $Pictures ('{0:00}-{1}-{2}.png' -f $script:Shot, $script:Now, $name)))
    $pen.Dispose(); $picture.Dispose()
}

# The first sign-in on Windows 11 asks about privacy over the whole screen. Nobody is there to answer.
function Clear-Screen {
    for ($i = 0; $i -lt 5; $i++) {
        $top = Get-Process -Id ([Pc]::At(500, 400)) -ErrorAction SilentlyContinue
        if (-not $top -or $top.Name -in 'explorer', 'hosted-compute-agent', 'conhost', 'WindowsTerminal') { return }
        Write-Host "closed what covered the screen: $($top.Name) '$($top.MainWindowTitle)'"
        Stop-Process -Id $top.Id -Force
        Start-Sleep -Seconds 2
    }
}

function Start-App {
    $process = Start-Process -FilePath $Exe -PassThru
    # Without a handle that is kept, its exit code is lost.
    [void]$process.Handle
    $script:Apps += $process
    # By its title: for a moment the only window is an empty one that winit keeps for its messages.
    for ($i = 0; $i -lt 1000 -and -not $process.HasExited -and $process.MainWindowTitle -ne 'OxiMend'; $i++) { Start-Sleep -Milliseconds 10; $process.Refresh() }
    if ($process.MainWindowTitle -ne 'OxiMend') { throw "No window in 10 seconds. Exited: $($process.HasExited)." }
    $window = [Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
    # Slint builds the tree for a screen reader when somebody first asks for it, a few milliseconds after the title.
    for ($i = 0; $i -lt 500 -and -not $window.FindFirst($Tree, $All); $i++) { Start-Sleep -Milliseconds 10 }
    if ($i -eq 500) { throw 'A screen reader finds nothing in the window.' }
    @{ process = $process; window = $window }
}
function Close-App($app) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    [void]$app.process.CloseMainWindow()
    if (-not $app.process.WaitForExit(10000)) { throw 'It stays after its window has closed.' }
    if ($app.process.ExitCode -ne 0) { throw "exit code $($app.process.ExitCode)" }
    Say "closed in $($clock.ElapsedMilliseconds) ms"
}
function Stop-App($app) { $app.process.Kill(); [void]$app.process.WaitForExit(10000) }

# What a screen reader finds. A part that goes away meanwhile is left out.
function Get-Parts($app) {
    foreach ($one in $app.window.FindAll($Tree, $All)) {
        try { $now = $one.Current; @{ element = $one; name = $now.Name; on = $now.IsEnabled; button = $now.ControlType -eq [Windows.Automation.ControlType]::Button } }
        catch [Windows.Automation.ElementNotAvailableException] { continue }
    }
}
function Get-Names($app) { @(Get-Parts $app | ForEach-Object { $_.name } | Where-Object { $_ }) }
# The first of these buttons that can be pressed, by the start of its name.
function Wait-Button($app, [string[]]$keys, [int]$seconds = 90) {
    $until = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $until) {
        $parts = @(Get-Parts $app | Where-Object { $_.button -and $_.on })
        foreach ($key in $keys) {
            $name = Get-Word $key
            foreach ($one in $parts) { if ($one.name.StartsWith($name)) { return @{ key = $key; element = $one.element; name = $one.name } } }
        }
        if ($app.process.HasExited) { throw "It has ended, exit code $($app.process.ExitCode)." }
        Start-Sleep -Milliseconds 100
    }
    throw "No button '$($keys -join "', '")'. The window has: $((Get-Names $app) -join ' | ')"
}
function Push-Button($app, [string]$key) {
    $button = Wait-Button $app $key
    $button.element.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    Say "pressed: $($button.name)"
}
function Test-Text($app, [string]$key) { $text = Get-Word $key; @(Get-Names $app | Where-Object { $_.Contains($text) }).Count -gt 0 }
function Assert-Text($app, [string]$key) { if (-not (Test-Text $app $key)) { throw "It does not say '$(Get-Word $key)'. It says: $((Get-Names $app) -join ' | ')" } }

function Get-Switch { [Microsoft.Win32.Registry]::GetValue($Settings.Replace('HKCU:', 'HKEY_CURRENT_USER'), 'ProxyEnable', 0) }
function Wait-Switch([int]$want) {
    for ($i = 0; $i -lt 1000; $i++) { if ((Get-Switch) -eq $want) { return }; Start-Sleep -Milliseconds 10 }
    throw "The proxy switch is $(Get-Switch), not $want"
}
function Set-Proxy([string]$server) {
    Set-ItemProperty -LiteralPath $Settings -Name ProxyServer -Value $server
    Set-ItemProperty -LiteralPath $Settings -Name ProxyEnable -Value 1 -Type DWord
    # Without it a program that started at once has seen no proxy, once in about 60 starts.
    [Pc]::TellProxy()
}

function Invoke-Proxy {
    Set-Proxy $Dead
    $app = Start-App
    [void](Wait-Button $app 'button.repair')
    Save-Picture 'offer'
    Push-Button $app 'button.repair'
    if ((Get-Switch) -ne 1) { throw 'It changed the setting before the person agreed.' }
    [void](Wait-Button $app 'entry.user_proxy_off.apply')
    Save-Picture 'sheet'
    Push-Button $app 'entry.user_proxy_off.apply'
    Wait-Switch 0
    [void](Wait-Button $app 'button.again')
    $names = Get-Names $app
    Say "after the repair: $($names -join ' | ')"
    Save-Picture 'works'
    if (@($names | Where-Object { $_ -eq (Get-Word 'button.again') }).Count -ne 1) { throw 'A screen reader reads the texts twice.' }
    Assert-Text $app 'end.works.title'

    Push-Button $app 'Changes made'
    [void](Wait-Button $app 'button.undo')
    Save-Picture 'changes'
    Push-Button $app 'button.undo'
    Wait-Switch 1
    if ((Get-ItemProperty -LiteralPath $Settings).ProxyServer -ne $Dead) { throw 'The address of the proxy is lost.' }
    Close-App $app
}

function Send-Key([string]$key) { [Windows.Forms.SendKeys]::SendWait($key); Start-Sleep -Milliseconds 200 }
# Where a screen reader would be now.
function Get-Focus($app) {
    $one = [Windows.Automation.AutomationElement]::FocusedElement.Current
    if ($one.ProcessId -ne $app.process.Id) { throw "Another program has the focus: $((Get-Process -Id $one.ProcessId -ErrorAction SilentlyContinue).Name) '$($one.Name)'" }
    if (-not $one.Name) { throw "The focus is on something without a name: $($one.ControlType.ProgrammaticName)" }
    @{ name = $one.Name; button = $one.ControlType -eq [Windows.Automation.ControlType]::Button }
}
function Step-To($app, [string]$key) {
    $name = Get-Word $key
    $met = @()
    for ($i = 0; $i -lt 12; $i++) {
        Send-Key '{TAB}'
        $at = Get-Focus $app
        if ($at.name.StartsWith($name)) { Say "Tab came to: $($at.name)"; return }
        $met += $at.name
    }
    throw "Tab does not reach '$name'. It went over: $($met -join ' | ')"
}
# Everything that the key passes on its way round.
function Get-Round($app, [string]$key) {
    @(for ($i = 0; $i -lt 8; $i++) {
        Send-Key $key
        $at = Get-Focus $app
        if (-not $at.button -and $at.name -notin (Get-Word 'ask.title'), (Get-Word 'ask.more.title')) { throw "The focus stands on what is no button: $($at.name)" }
        $at.name
    })
}
function Invoke-Keyboard {
    Set-Proxy $Dead
    $app = Start-App
    [void](Wait-Button $app 'button.repair')
    $page = Get-Round $app '{TAB}'
    Say "Tab on the page: $($page -join ' | ')"
    Step-To $app 'button.repair'
    Save-Picture 'page'
    foreach ($way in 'escape', 'apply') {
        Send-Key '{ENTER}'
        [void](Wait-Button $app 'entry.user_proxy_off.apply')
        Say "a new sheet has the focus on: $((Get-Focus $app).name)"
        foreach ($key in '{TAB}', '+{TAB}') {
            $round = Get-Round $app $key
            Say "$key in the sheet: $($round -join ' | ')"
            $want = @((Get-Word 'entry.user_proxy_off.apply'), (Get-Word 'button.no'))
            if (@($round | Where-Object { $_ -notin $want }).Count) { throw "The focus leaves the open sheet: $($round -join ' | ')" }
            if (@($round | Sort-Object -Unique).Count -ne 2) { throw "The key does not reach both buttons: $($round -join ' | ')" }
        }
        Save-Picture "sheet-$way"
        if ($way -eq 'escape') {
            Send-Key '{ESC}'
            [void](Wait-Button $app 'button.repair')
            if ((Get-Switch) -ne 1) { throw 'Escape has changed the setting.' }
            $at = (Get-Focus $app).name
            if ($at -ne (Get-Word 'button.repair')) { throw "After Escape the focus is on '$at', not where it was." }
        }
    }
    Step-To $app 'entry.user_proxy_off.apply'
    Send-Key '{ENTER}'
    Wait-Switch 0
    [void](Wait-Button $app 'button.again')
    Say "after the repair the focus is on: $((Get-Focus $app).name)"
    Step-To $app 'Changes made'
    Send-Key ' '
    [void](Wait-Button $app 'button.undo')
    Step-To $app 'button.undo'
    Save-Picture 'undo'
    Send-Key '{ENTER}'
    Wait-Switch 1
    [void](Wait-Button $app 'button.repair', 'button.again')
    Say "after the undo the focus is on: $((Get-Focus $app).name)"

    # A whole conversation. The proxy has nothing to do with it.
    Step-To $app 'ask.title'
    Send-Key 'the disk is full{ENTER}'
    $end = Wait-Button $app 'button.tell', 'button.helped'
    Say "with the answer the focus is on: $((Get-Focus $app).name)"
    # The buttons of the answer can be pressed after half a second.
    Start-Sleep -Milliseconds 600
    Send-Key '{TAB}'
    $at = (Get-Focus $app).name
    if ($at -ne $end.name) { throw "Tab comes to '$at' first, not to '$($end.name)'." }
    $round = Get-Round $app '{TAB}'
    Say "Tab in the conversation: $($round -join ' | ')"
    foreach ($key in 'button.close', 'ask.more.title', 'Find the cause', 'About. Made with Slint') {
        if ($round -notcontains (Get-Word $key)) { throw "Tab does not reach '$(Get-Word $key)' in the conversation." }
    }
    Save-Picture 'conversation'
    Step-To $app 'About. Made with Slint'
    Send-Key '{ENTER}'
    Wait-Text $app 'sheet.about.title' 5
    Send-Key '{ESC}'
    $at = (Get-Focus $app).name
    if ($at -ne (Get-Word 'About. Made with Slint')) { throw "After the sheet the focus is on '$at'." }
    Send-Key '{ESC}'
    Assert-Text $app 'talk.asked'
    Step-To $app 'ask.more.title'
    Send-Key 'since today{ENTER}'
    Wait-Text $app 'talk.added' 10
    [void](Wait-Button $app 'button.tell', 'button.helped')
    Start-Sleep -Milliseconds 600
    Step-To $app 'button.close'
    Send-Key '{ENTER}'
    [void](Wait-Button $app 'button.repair', 'button.again')
    $at = (Get-Focus $app).name
    if ($at -ne (Get-Word 'ask.title')) { throw "After the conversation the focus is on '$at'." }
    Send-Key '%{F4}'
    if (-not $app.process.WaitForExit(10000) -or $app.process.ExitCode -ne 0) { throw 'Alt+F4 does not close it.' }
}

function Invoke-CloseCheck {
    # An address for documents: nobody answers, and the check waits for that.
    Set-Proxy '192.0.2.1:8080'
    foreach ($how in 'close', 'kill') {
        $app = Start-App
        Assert-Text $app 'now.looking.title'
        Start-Sleep -Milliseconds 1500
        Assert-Text $app 'now.looking.title'
        Save-Picture $how
        if ($how -eq 'close') { Close-App $app } else { Stop-App $app }
        $app = Start-App
        $end = Wait-Button $app 'button.repair', 'button.details', 'button.again', 'button.ok'
        Save-Picture "after-$how"
        Say "after $($how): $($end.name)"
        if ($end.key -eq 'button.ok') { throw "A check that was cut short leaves a notice: $((Get-Names $app) -join ' | ')" }
        Close-App $app
    }
}

function Invoke-CloseChange {
    foreach ($how in 'close', 'kill') {
        # From before the write until long after it, while the sites are checked.
        foreach ($delay in 0, 10, 40, 150, 600) {
            Set-Proxy $Dead
            $app = Start-App
            Push-Button $app 'button.repair'
            $yes = Wait-Button $app 'entry.user_proxy_off.apply'
            $yes.element.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
            Start-Sleep -Milliseconds $delay
            if ($how -eq 'close') { Close-App $app } else { Stop-App $app }
            $off = (Get-Switch) -eq 0

            $app = Start-App
            $end = Wait-Button $app 'button.ok', 'button.repair', 'button.again'
            $names = Get-Names $app
            Say "$how after $delay ms, proxy off: $off, then: $($end.name); $($names[2..4] -join ' | ')"
            Save-Picture "$how-$delay"
            if ($end.key -eq 'button.ok') {
                Say "notice: $($names -join ' | ')"
                Push-Button $app 'button.ok'
                [void](Wait-Button $app 'button.repair', 'button.again')
            }
            if ($off -ne ((Get-Switch) -eq 0)) { throw 'The next start has changed the setting without a question.' }
            if ($off) {
                Assert-Text $app 'end.works.title'
                # Unless the check had come to its end before.
                $told = ($names -match ($Words['helped.back'] -replace ' *\{0\}.*')).Count -gt 0
                Say "it tells what the change has brought: $told"
                if (-not $told -and $delay -lt 600) { throw 'It does not say what the change has brought.' }
                Push-Button $app 'Changes made'
                Push-Button $app 'button.undo'
                Wait-Switch 1
                [void](Wait-Button $app 'button.repair', 'button.again')
            }
            elseif ($end.key -eq 'button.again') { throw 'The proxy is on, and nothing is offered.' }
            Close-App $app
        }
    }
}

function Invoke-Two {
    Set-Proxy $Dead
    $one = Start-App
    [void](Wait-Button $one 'button.repair')
    $two = Start-App
    [void](Wait-Button $two 'button.ok')
    Assert-Text $two 'trouble.busy.title'
    Save-Picture 'second'
    Push-Button $two 'button.ok'
    $end = Wait-Button $two 'button.details', 'button.again', 'button.repair'
    Say "the second one goes on with: $($end.name)"
    if ($end.key -eq 'button.repair') { throw 'The second copy offers a change it cannot write down.' }
    # The first one is not disturbed.
    Push-Button $one 'button.repair'
    Push-Button $one 'entry.user_proxy_off.apply'
    Wait-Switch 0
    [void](Wait-Button $one 'button.again')
    Assert-Text $one 'end.works.title'
    Close-App $one
    Push-Button $two 'button.again'
    # Without the first one it may work, and it knows what the first one has done.
    Start-Sleep -Milliseconds 500
    [void](Wait-Button $two 'button.again')
    if (Test-Text $two 'trouble.busy.title') { throw 'It still says that another window is open.' }
    Assert-Text $two 'end.works.title'
    Save-Picture 'second-alone'
    Push-Button $two 'Changes made'
    Push-Button $two 'button.undo'
    Wait-Switch 1
    Close-App $two
}

function Invoke-Scale {
    foreach ($case in @('1', 1024, 768), @('1.25', 1366, 768), @('1.5', 1920, 1080), @('1.5', 1024, 768), @('2', 1920, 1080), @('2', 1600, 1200)) {
        $scale, $width, $height = $case
        $code = [Pc]::SetScreen($width, $height)
        Start-Sleep -Seconds 1
        $env:SLINT_SCALE_FACTOR = $scale
        $app = Start-App
        [void](Wait-Button $app 'button.again')
        $at = $app.window.Current.BoundingRectangle
        $fits = $at.Left -ge 0 -and $at.Top -ge 0 -and $at.Right -le $width -and $at.Bottom -le $height
        Say "scale $scale, screen $width x $height ($code), window $at, fits: $fits"
        Save-Picture "$scale-$width"
        if (-not $fits) { throw 'A part of the window is outside the screen.' }
        Send-Question $app 'the disk is full'
        $end = Wait-Button $app 'button.tell', 'button.helped'
        Save-Picture "$scale-$width-answer"
        foreach ($key in $end.key, 'button.close', 'Find the cause') {
            $place = (Wait-Button $app $key).element.Current.BoundingRectangle
            if ($place.Width -lt 1 -or -not $at.Contains($place)) { throw "'$(Get-Word $key)' is at $place, outside the window." }
        }
        Close-Answer $app
        Close-App $app
    }
    foreach ($scale in '1.5', '2') {
        [void][Pc]::SetScreen(1600, 1200)
        $env:SLINT_SCALE_FACTOR = $scale
        Invoke-Proxy
    }
}

# Windows speaks another language to a user once it is installed, and normally after a new sign-in, which a
# runner does not have. So this looks at what the program itself is told.
function Invoke-Russian {
    $desk = 'HKCU:\Control Panel\Desktop'
    $mui = 'HKLM:\SYSTEM\CurrentControlSet\Control\MUI\UILanguages\ru-RU'
    $ways = @(
        @{ name = 'the setting of the user'; do = { Set-ItemProperty -LiteralPath $desk -Name PreferredUILanguages -Type MultiString -Value 'ru-RU' } },
        @{ name = 'a language that only says it is installed'; do = {
                [void](New-Item -Path $mui -Force)
                Set-ItemProperty -LiteralPath $mui -Name LCID -Type DWord -Value 0x419
                Set-ItemProperty -LiteralPath $mui -Name Type -Type DWord -Value 0x91
            }
        },
        @{ name = 'the language pack'; do = {
                if (-not (Get-Command Install-Language -ErrorAction SilentlyContinue)) { Say 'This Windows has no Install-Language.'; return }
                Remove-Item -LiteralPath $mui -Recurse -Force
                Install-Language ru-RU | Out-Null
                Set-ItemProperty -LiteralPath $desk -Name PreferredUILanguages -Type MultiString -Value 'ru-RU'
            }
        }
    )
    foreach ($way in $ways) {
        $clock = [Diagnostics.Stopwatch]::StartNew()
        & $way.do
        $app = Start-App
        [void](Get-Names $app)
        $script:Words = Read-Words 'ru'
        $speaks = Test-Text $app 'Memory'
        Stop-App $app
        Say "$($way.name), $([int]$clock.Elapsed.TotalSeconds) s: Russian is $speaks"
        if ($speaks) { Invoke-Proxy; return }
    }
    throw 'Not possible here: Windows does not speak Russian to a new process without a new sign-in.'
}

# Writes into the field as a screen reader does, and presses the button beside it.
function Send-Question($app, [string]$question) {
    $title = Get-Word 'ask.title'
    $field = Get-Parts $app | Where-Object { $_.name -eq $title -and $_.element.Current.ControlType -eq [Windows.Automation.ControlType]::Edit } | Select-Object -First 1
    if (-not $field) { throw "There is no field '$title'. The window has: $((Get-Names $app) -join ' | ')" }
    $field.element.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue($question)
    Push-Button $app 'Find the cause'
}
# The same in the conversation.
# Not `$words`: a function that is called sees the variables of its caller, and Get-Word reads that name.
function Send-More($app, [string]$said) {
    $title = Get-Word 'ask.more.title'
    $field = Get-Parts $app | Where-Object { $_.name -eq $title -and $_.on -and $_.element.Current.ControlType -eq [Windows.Automation.ControlType]::Edit } | Select-Object -First 1
    if (-not $field) { throw "There is no field '$title'. The window has: $((Get-Names $app) -join ' | ')" }
    $field.element.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue($said)
    Push-Button $app 'Find the cause'
    Wait-Text $app 'talk.added' 10
}
function Close-Answer($app) {
    Push-Button $app 'button.close'
    [void](Wait-Button $app 'button.repair', 'button.again')
}
# The line of a check that is over: its name and what it has brought. Slint hides from a screen reader what is
# scrolled away, as on a low window with a long answer, so the keys have to bring it back.
function Get-Result($app, [string]$check) {
    $name = (Get-Word "check.$check") + ': '
    for ($i = 0; $i -lt 4; $i++) {
        $line = Get-Names $app | Where-Object { $_.StartsWith($name) -and $_.Length -gt $name.Length } | Select-Object -First 1
        if ($line) { break }
        Say 'Page Up'
        Send-Key '{PGUP}'
    }
    if (-not $line) { throw "No result of '$name'. The window has: $((Get-Names $app) -join ' | ')" }
    Say "result: $line"
    $line
}
# Clear questions on a PC without a model: what was looked at with its results, and a repair.
function Invoke-Ask {
    $file = "$env:LOCALAPPDATA\OxiMend\question.json"
    $app = Start-App
    [void](Wait-Button $app 'button.again')
    Send-Question $app 'the disk is full'
    # The first button of the answer: more words, or steps when the runner is short of space.
    $end = Wait-Button $app 'button.tell', 'button.helped'
    Say "the answer: $((Get-Names $app) -join ' | ')"
    Save-Picture 'answer'
    $line = Get-Result $app 'disk_space'
    $full = $line.Contains((Get-Word 'brief.disk_full'))
    if ($full -ne ($end.key -eq 'button.helped')) { throw "The line and the answer do not agree: $line, $($end.name)" }
    if ($end.key -eq 'button.tell') { Assert-Text $app 'over.nothing.title' }
    if (@(Get-Names $app | Where-Object { $_ -eq $line }).Count -ne 1) { throw 'A screen reader reads the line twice.' }
    if (Test-Text $app 'System drive') { throw 'A screen reader still finds the page behind the conversation.' }
    if (-not (Test-Path -LiteralPath $file)) { throw 'The question is not written down, so a crash would lose it.' }

    Send-More $app 'and the computer is very slow'
    [void](Wait-Button $app 'button.tell', 'button.helped')
    if (-not @(Get-Names $app | Where-Object { $_.Contains('the disk is full') }).Count) { throw 'The first words are gone.' }
    [void](Get-Result $app 'memory')
    Save-Picture 'more'
    Close-Answer $app
    for ($i = 0; $i -lt 50 -and (Test-Path -LiteralPath $file); $i++) { Start-Sleep -Milliseconds 100 }
    if (Test-Path -LiteralPath $file) { throw 'The words of the person stay on the disk.' }

    Set-Proxy $Dead
    Send-Question $app 'no internet since yesterday'
    [void](Wait-Button $app 'button.fix')
    [void](Get-Result $app 'network')
    Assert-Text $app 'entry.user_proxy_off.title'
    Save-Picture 'change'
    Push-Button $app 'button.fix'
    [void](Wait-Button $app 'entry.user_proxy_off.apply')
    Save-Picture 'repair'
    if ((Get-Switch) -ne 1) { throw 'The answer has changed a setting.' }
    Push-Button $app 'entry.user_proxy_off.apply'
    Wait-Switch 0
    [void](Wait-Button $app 'button.again')
    Assert-Text $app 'end.works.title'
    Save-Picture 'works'
    # A question that is cut by closing the window leaves nothing either.
    Send-Question $app 'the computer is very slow'
    Close-App $app
    if (Test-Path -LiteralPath $file) { throw 'The words of a question that was cut stay on the disk.' }
}

$Tasks = 'OxiMend network'
# The job is lost when the network stays away, so Windows itself brings it back too.
function Set-Watchdog {
    $do = New-ScheduledTaskAction -Execute powershell.exe -Argument '-NoProfile -Command "Get-NetAdapter | Enable-NetAdapter -Confirm:$false"'
    $when = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(3)
    Register-ScheduledTask -TaskName $Tasks -Action $do -Trigger $when -User SYSTEM -RunLevel Highest -Force | Out-Null
}
function Get-MainAdapter {
    $route = Get-NetRoute -DestinationPrefix '0.0.0.0/0' | Sort-Object { $_.RouteMetric + $_.InterfaceMetric } | Select-Object -First 1
    $route.InterfaceAlias
}
function Wait-Network {
    for ($i = 0; $i -lt 60; $i++) {
        try { (New-Object Net.Sockets.TcpClient).Connect('learn.microsoft.com', 443); return } catch { Start-Sleep -Seconds 1 }
    }
    throw 'The network did not come back.'
}
function Invoke-Offline {
    Set-Watchdog
    $app = Start-App
    [void](Wait-Button $app 'button.again')
    Assert-Text $app 'end.works.title'
    $adapters = @(Get-NetAdapter -Physical | Where-Object Status -eq 'Up')
    $adapters | Disable-NetAdapter -Confirm:$false
    try {
        Push-Button $app 'button.again'
        Start-Sleep -Milliseconds 500
        $end = Wait-Button $app 'button.details', 'button.again', 'button.repair'
        Say "without a network: $($end.name); $((Get-Names $app) -join ' | ')"
        Save-Picture 'gone'
        if (Test-Text $app 'end.works.title') { throw 'It says that the internet works.' }
        if ($end.key -eq 'button.details') {
            Push-Button $app 'button.details'
            [void](Wait-Button $app 'button.close')
            Say "found: $((Get-Names $app) -join ' | ')"
            Save-Picture 'found'
            Push-Button $app 'button.close'
        }
        # And one that starts without a network.
        Close-App $app
        $app = Start-App
        $end = Wait-Button $app 'button.details', 'button.again', 'button.repair'
        Say "started without a network: $($end.name)"
        if (Test-Text $app 'end.works.title') { throw 'It says that the internet works.' }
    }
    finally { $adapters | Enable-NetAdapter -Confirm:$false; Wait-Network }
    Push-Button $app 'button.again'
    Start-Sleep -Milliseconds 500
    [void](Wait-Button $app 'button.again')
    Assert-Text $app 'end.works.title'
    Save-Picture 'back'
    Close-App $app
}

# The question of the worker, in a window of its own.
function Push-Agree {
    for ($i = 0; $i -lt 300; $i++) {
        $worker = Get-Process OxiMendWorker -ErrorAction SilentlyContinue | Where-Object MainWindowTitle -eq 'OxiMend' | Select-Object -First 1
        if ($worker) {
            [void]$worker.Handle
            Save-Picture 'worker'
            [Pc]::Agree($worker.MainWindowHandle)
            return $worker
        }
        Start-Sleep -Milliseconds 100
    }
    throw 'The worker does not ask.'
}
# The app, or the app and its worker, die while the network adapter is off. That is less than a tenth of a second
# and Windows may not answer meanwhile. Windows Server 2022 had it up again six times of six (2026-12-28), so the
# walk switches it off itself then: an unfinished change leads to the same question. A finished one does not, and
# the two die again.
function Invoke-CutRestart {
    $main = Get-MainAdapter
    foreach ($who in 'app', 'both', 'both', 'both', 'both') {
        Set-Watchdog
        # Only the program is cut off from the network, so Windows and the job do not notice.
        New-NetFirewallRule -DisplayName 'OxiMend walk' -Direction Outbound -Program $Exe -Action Block | Out-Null
        $app = Start-App
        Push-Button $app 'button.details'
        $Words.pick = (Get-Word 'button.pick') + ': ' + (Get-Word 'cause.adapter.title')
        [void](Wait-Button $app 'button.close')
        Say "found: $((Get-Names $app) -join ' | ')"
        Save-Picture "$who-found"
        # The sheet of a change that was picked opens by itself.
        Push-Button $app 'pick'
        Push-Button $app 'entry.adapter_restart.apply'
        $worker = Push-Agree
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $die = if ($who -eq 'both') { $worker, $app.process } else { , $app.process }
        $seen = [Pc]::KillWhileOff($main, $die)
        Say "killed: $who, $($clock.ElapsedMilliseconds) ms after the yes, the adapter was seen off: $seen"
        [void]$app.process.WaitForExit(10000)
        Remove-NetFirewallRule -DisplayName 'OxiMend walk'
        if (-not $worker.WaitForExit(60000)) { throw 'The worker outlives its app.' }
        Start-Sleep -Seconds 1
        $now = (Get-NetAdapter -Name $main).Status
        Say "the adapter is now: $now"
        $byWalk = $who -eq 'both' -and $now -eq 'Up'
        if ($byWalk) {
            Disable-NetAdapter -Name $main -Confirm:$false
            Say 'the walk has switched the adapter off'
        }

        $app = Start-App
        [void](Wait-Button $app 'button.look')
        Say "next start: $((Get-Names $app) -join ' | ')"
        Save-Picture "$who-next"
        Push-Button $app 'button.look'
        $end = Wait-Button $app 'button.answer', 'button.again', 'button.repair', 'button.ok'
        Say "after the look: $((Get-Names $app) -join ' | ')"
        Save-Picture "$who-look"
        if ($end.key -eq 'button.answer') {
            Push-Button $app 'button.answer'
            [void](Wait-Button $app 'button.switch_on')
            Assert-Text $app 'unfinished.adapter'
            Save-Picture "$who-unfinished"
            Push-Button $app 'button.switch_on'
            [void](Push-Agree)
            [void](Wait-Button $app 'button.again', 'button.repair', 'button.ok')
        }
        # The two died too late: the change was finished, so there is nothing to ask.
        elseif ($byWalk) { Enable-NetAdapter -Name $main -Confirm:$false }
        Wait-Network
        if ((Get-NetAdapter -Name $main).Status -ne 'Up') { throw 'The adapter stays off.' }
        Save-Picture "$who-end"
        Close-App $app
        if ($who -eq 'both' -and $end.key -eq 'button.answer') { return }
    }
    throw 'No restart was cut short, or the next start did not ask about it.'
}

# The real engine and model: gigabytes and minutes, so only the workflow 'engine' asks for it.
function Get-Engine { Get-Process llama-server -ErrorAction SilentlyContinue }
function Wait-Text($app, [string]$key, [int]$seconds) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    # A text with a number in it is known by what stands before the number.
    $text = (Get-Word $key) -replace ' *\{0\}.*'
    while (-not @(Get-Names $app | Where-Object { $_.Contains($text) }).Count) {
        if ($app.process.HasExited) { throw "It has ended, exit code $($app.process.ExitCode)." }
        if ($clock.Elapsed.TotalSeconds -gt $seconds) { throw "It does not say '$text' in $seconds seconds. It says: $((Get-Names $app) -join ' | ')" }
        Start-Sleep -Milliseconds 200
    }
    Say "after $([int]$clock.Elapsed.TotalSeconds) s: $text"
}
function Push-Line($app, [string]$key) {
    $text = (Get-Word $key) -replace ' *\{0\}.*'
    $line = Get-Parts $app | Where-Object { $_.button -and $_.name.StartsWith($text) } | Select-Object -First 1
    if (-not $line) { throw "No line '$text'. The window has: $((Get-Names $app) -join ' | ')" }
    $line.element.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
}
function Invoke-Model {
    $app = Start-App
    [void](Wait-Button $app 'button.again')
    Wait-Text $app 'model.line.offer' 20
    Push-Line $app 'model.line.offer'
    Wait-Text $app 'sheet.model.title' 5
    Save-Picture 'offer'
    # The start of 'Download 2.6 GB'.
    $Words['fetch'] = (Get-Word 'model.fetch') -replace ' *\{0\}.*'
    Push-Button $app 'fetch'
    Wait-Text $app 'model.line.fetching' 20
    Save-Picture 'fetching'
    Push-Button $app 'button.stop'
    Push-Button $app 'model.go_on'
    Wait-Text $app 'model.line.ready' 900
    Save-Picture 'ready'
    Push-Button $app 'button.close'

    # From the set of DECISIONS D12, one that code does not recognise.
    $cases = Get-Content -Encoding UTF8 -LiteralPath "$PSScriptRoot/../core/tests/fixtures/agent-cases-new.txt"
    foreach ($id in 'new-b-25', 'ru-net-sites') {
        if ($id -eq 'ru-net-sites') { $cases = Get-Content -Encoding UTF8 -LiteralPath "$PSScriptRoot/../core/tests/fixtures/agent-cases.txt" }
        $at = [array]::IndexOf($cases, "id: $id")
        $question = @($cases[$at..($at + 6)] | Where-Object { $_ -like 'say: *' })[0].Substring(5)
        $clock = [Diagnostics.Stopwatch]::StartNew()
        Send-Question $app $question
        if ($id -eq 'new-b-25') { Wait-Text $app 'help.thinking.model' 60; Save-Picture 'thinking' }
        $end = Wait-Button $app 'button.tell', 'button.helped', 'button.fix' 600
        Say "$id after $([int]$clock.Elapsed.TotalSeconds) s, $($end.name): $((Get-Names $app) -join ' | ')"
        Save-Picture "answer-$id"
        $seen = (Get-Content -Raw -Encoding UTF8 -LiteralPath "$env:LOCALAPPDATA\OxiMend\question.json" | ConvertFrom-Json).seen
        Say "checks: $(@($seen | ForEach-Object { "$($_.check) $($_.status)" }) -join ', ')"
        $engine = Get-Engine
        if ($id -eq 'new-b-25') {
            Assert-Text $app 'note.said'
            if (@($engine).Count -ne 1) { throw "$(@($engine).Count) engines" }
            Say "the engine has $([int]($engine.WorkingSet64 / 1MB)) MB with the model file, $([int]($engine.PrivateMemorySize64 / 1MB)) MB of its own"
        }
        Close-Answer $app
    }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while (Get-Engine) {
        if ($clock.Elapsed.TotalSeconds -gt 360) { throw 'The engine stays after six minutes without a question.' }
        Start-Sleep -Milliseconds 500
    }
    Say "the engine was gone $([int]$clock.Elapsed.TotalSeconds) s after the last answer was put away"
    if ($clock.Elapsed.TotalSeconds -lt 200) { throw 'The engine has not waited for the next question.' }
    Close-App $app
    if (Test-Path -LiteralPath "$env:LOCALAPPDATA\OxiMend\question.json") { throw 'The words of the person stay on the disk.' }
}

if ($Pictures) { Clear-Screen }
$old = Get-ItemProperty -LiteralPath $Settings
$table = @('| Scenario | Result | Seconds |', '|---|---|---|')
$failed = 0
foreach ($name in $Scenario) {
    $script:Now = $name
    $clock = [Diagnostics.Stopwatch]::StartNew()
    # Programs of the runner open windows of their own and take the keyboard. That gets one more try. A focus
    # that our program loses is lost again.
    foreach ($try in 1, 2) {
        # A scenario that fails must not leave its settings, its processes or its record to the next one.
        try {
            foreach ($folder in $env:LOCALAPPDATA, $env:ProgramData) { Remove-Item -Recurse -Force -Path "$folder\OxiMend" -ErrorAction SilentlyContinue }
            if ($Pictures) { [void][Pc]::SetScreen(1600, 1200) }
            switch ($name) {
                'proxy' { Invoke-Proxy }
                'keyboard' { Invoke-Keyboard }
                'close-check' { Invoke-CloseCheck }
                'close-change' { Invoke-CloseChange }
                'two' { Invoke-Two }
                'scale' { Invoke-Scale }
                'russian' { Invoke-Russian }
                'offline' { Invoke-Offline }
                'cut-restart' { Invoke-CutRestart }
                'ask' { Invoke-Ask }
                'model' { Invoke-Model }
            }
            $result = 'passed'
        }
        catch {
            $result = "failed: $($_.Exception.Message)" -replace '\s*\r?\n\s*', ' '
            Say "$result; the proxy switch is $(Get-Switch) $($_.ScriptStackTrace)"
            Save-Picture 'failed'
        }
        finally {
            foreach ($app in $script:Apps) { if (-not $app.HasExited) { $app.Kill() } }
            $script:Apps = @()
            $env:SLINT_SCALE_FACTOR = $null
            $script:Words = Read-Words 'en'
            foreach ($value in 'ProxyServer', 'ProxyEnable') {
                if ($null -eq $old.$value) { Remove-ItemProperty -LiteralPath $Settings -Name $value -ErrorAction SilentlyContinue }
                else { Set-ItemProperty -LiteralPath $Settings -Name $value -Value $old.$value }
            }
            [Pc]::TellProxy()
            if ($name -in 'offline', 'cut-restart') {
                Remove-NetFirewallRule -DisplayName 'OxiMend walk' -ErrorAction SilentlyContinue
                Get-NetAdapter | Where-Object Status -eq 'Disabled' | Enable-NetAdapter -Confirm:$false
                Unregister-ScheduledTask -TaskName $Tasks -Confirm:$false -ErrorAction SilentlyContinue
            }
        }
        if ($result -notlike 'failed: Another program has the focus*') { break }
    }
    if ($result -ne 'passed') { $failed++ }
    $table += "| $name | $($result.Replace('|', '/')) | $([int]$clock.Elapsed.TotalSeconds) |"
}
$table | Write-Host
if ($Pictures) { $table | Set-Content -LiteralPath (Join-Path $Pictures 'results.md') -Encoding UTF8 }
if ($failed) { throw "$failed of $($Scenario.Count) failed" }
