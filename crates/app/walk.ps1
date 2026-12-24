# Walks through the real program as a person would: a dead proxy is set, the window offers to turn it off, the
# internet comes back, and the change is undone again. It changes the proxy of the user, so it runs only on a
# machine that is thrown away.
#
#   powershell -File crates/app/walk.ps1 -Exe target/release/OxiMend.exe
[CmdletBinding()]
param([Parameter(Mandatory = $true)][string]$Exe)
$ErrorActionPreference = 'Stop'
if (-not $env:CI -or $env:OXIMEND_DISPOSABLE -ne '1') { throw 'Only for a disposable machine.' }
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$Settings = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings'
$Tree = [Windows.Automation.TreeScope]::Descendants
$All = [Windows.Automation.Condition]::TrueCondition

function Get-Switch { (Get-ItemProperty -LiteralPath $Settings).ProxyEnable }
function Get-Names($window) { @($window.FindAll($Tree, $All) | ForEach-Object { $_.Current.Name } | Where-Object { $_ }) }
# The button whose name starts like this, as a screen reader finds it.
function Wait-Button($window, [string]$name) {
    $until = (Get-Date).AddSeconds(90)
    while ((Get-Date) -lt $until) {
        foreach ($one in $window.FindAll($Tree, $All)) {
            if ($one.Current.Name -like "$name*" -and $one.Current.IsEnabled -and $one.Current.ControlType -eq [Windows.Automation.ControlType]::Button) { return $one }
        }
        Start-Sleep -Milliseconds 200
    }
    throw "No button '$name'. The window has: $((Get-Names $window) -join ' | ')"
}
function Push-Button($window, [string]$name) {
    $button = Wait-Button $window $name
    $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    Write-Host "pressed: $name"
}
function Wait-Switch([int]$want) {
    for ($i = 0; $i -lt 100; $i++) { if ((Get-Switch) -eq $want) { return }; Start-Sleep -Milliseconds 100 }
    throw "The proxy switch is $(Get-Switch), not $want"
}

$old = Get-ItemProperty -LiteralPath $Settings
$app = $null
# A start that fails must not leave the dead proxy behind.
try {
    # Nothing listens at the discard port.
    Set-ItemProperty -LiteralPath $Settings -Name ProxyServer -Value '127.0.0.1:9'
    Set-ItemProperty -LiteralPath $Settings -Name ProxyEnable -Value 1 -Type DWord
    $app = Start-Process -FilePath $Exe -PassThru
    # By its title: for a moment the only window is an empty one that winit keeps for its messages.
    for ($i = 0; $i -lt 100 -and $app.MainWindowTitle -ne 'OxiMend'; $i++) { Start-Sleep -Milliseconds 100; $app.Refresh() }
    if ($app.MainWindowTitle -ne 'OxiMend') { throw "No window in 10 seconds. Exited: $($app.HasExited)." }
    $window = [Windows.Automation.AutomationElement]::FromHandle($app.MainWindowHandle)

    Push-Button $window 'Repair the internet'
    if ((Get-Switch) -ne 1) { throw 'It changed the setting before the person agreed.' }
    Push-Button $window 'Turn off the proxy'
    Wait-Switch 0
    [void](Wait-Button $window 'Check again')
    $names = Get-Names $window
    Write-Host "after the repair: $($names -join ' | ')"
    if (@($names | Where-Object { $_ -eq 'Check again' }).Count -ne 1) { throw 'A screen reader reads the texts twice.' }
    if (-not ($names -match 'The internet works')) { throw 'The internet did not come back.' }

    Push-Button $window 'Changes made'
    Push-Button $window 'Undo'
    Wait-Switch 1
    if ((Get-ItemProperty -LiteralPath $Settings).ProxyServer -ne '127.0.0.1:9') { throw 'The address of the proxy is lost.' }

    [void]$app.CloseMainWindow()
    if (-not $app.WaitForExit(10000)) { throw 'It stays after its window has closed.' }
    if ($app.ExitCode -ne 0) { throw "exit code $($app.ExitCode)" }
}
finally {
    if ($app -and -not $app.HasExited) { $app.Kill() }
    foreach ($name in 'ProxyServer', 'ProxyEnable') {
        if ($null -eq $old.$name) { Remove-ItemProperty -LiteralPath $Settings -Name $name -ErrorAction SilentlyContinue }
        else { Set-ItemProperty -LiteralPath $Settings -Name $name -Value $old.$name }
    }
}
