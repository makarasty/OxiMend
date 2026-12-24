$ErrorActionPreference = 'Continue'
$cv = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
"$((Get-CimInstance Win32_OperatingSystem).Caption) $($cv.DisplayVersion) $($cv.CurrentBuild).$($cv.UBR) $($cv.EditionID) image $env:ImageOS $env:ImageVersion"
"workspace $env:GITHUB_WORKSPACE temp $env:RUNNER_TEMP arch $env:PROCESSOR_ARCHITECTURE wow $env:PROCESSOR_ARCHITEW6432 64 $([Environment]::Is64BitProcess) user $env:USERNAME session $((Get-Process -Id $PID).SessionId)"
"cpu $((Get-CimInstance Win32_Processor).Name) cores $([Environment]::ProcessorCount) memory $((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory/1GB)"
Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' | Select-Object EnableLUA, ConsentPromptBehaviorAdmin, PromptOnSecureDesktop | Format-List
whoami /groups | Select-String 'Label|S-1-5-32-544'
Get-NetFirewallProfile | Format-Table Name, Enabled, DefaultOutboundAction
Get-NetAdapter | Format-Table Name, InterfaceDescription, Status, HardwareInterface
Get-NetIPInterface | Format-Table InterfaceAlias, AddressFamily, Dhcp, ConnectionState
Get-DnsClientServerAddress | Format-Table InterfaceAlias, AddressFamily, ServerAddresses
"languages: $((Get-CimInstance Win32_OperatingSystem).MUILanguages -join ' ')"
$code = @'
using System; using System.Text; using System.Collections.Generic; using System.Runtime.InteropServices;
public static class T {
  [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)] static extern bool GetUserPreferredUILanguages(uint f, out uint n, char[] b, ref uint c);
  public static string Lang() { uint n, c = 0; GetUserPreferredUILanguages(8, out n, null, ref c); var b = new char[c]; GetUserPreferredUILanguages(8, out n, b, ref c); return new string(b).Replace('\0', ' '); }
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] public struct DM { [MarshalAs(UnmanagedType.ByValTStr, SizeConst=32)] public string name; public short sv, dv, size, extra; public int fields, x, y, o, fo; public short color, duplex, yres, tt, collate; [MarshalAs(UnmanagedType.ByValTStr, SizeConst=32)] public string form; public short log; public int bpp, w, h, flags, freq, a, b, c, d, e, f, g, i; }
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern bool EnumDisplaySettingsW(string d, int m, ref DM dm);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int ChangeDisplaySettingsW(ref DM dm, int flags);
  public static string Modes() { var s = new SortedSet<string>(); var dm = new DM(); dm.size = (short)Marshal.SizeOf(dm); for (int i = 0; EnumDisplaySettingsW(null, i, ref dm); i++) s.Add(dm.w + "x" + dm.h); return string.Join(" ", s); }
  public static int Set(int w, int h) { var dm = new DM(); dm.size = (short)Marshal.SizeOf(dm); EnumDisplaySettingsW(null, -1, ref dm); dm.w = w; dm.h = h; dm.fields = 0x180000; return ChangeDisplaySettingsW(ref dm, 0); }
}
'@
Add-Type -TypeDefinition $code
Add-Type -AssemblyName System.Windows.Forms
"modes: $([T]::Modes())"
"screen $([Windows.Forms.Screen]::PrimaryScreen.Bounds)"
foreach ($m in @(2560, 1600), @(1920, 1200), @(1920, 1080), @(1600, 1200)) { "set $m -> $([T]::Set($m[0], $m[1]))"; Start-Sleep 1; "  $([Windows.Forms.SystemInformation]::VirtualScreen)" }
$code | Set-Content "$env:RUNNER_TEMP\t.cs"
function Ask([string]$what) { "$what : " + (powershell -NoProfile -Command "Add-Type -TypeDefinition (Get-Content -Raw '$env:RUNNER_TEMP\t.cs'); [T]::Lang()") }
Ask 'at first'
$desk = 'HKCU:\Control Panel\Desktop'
Get-ItemProperty $desk | Select-Object PreferredUILanguages, PreferredUILanguagesPending, MultiUILanguageId | Format-List
Set-ItemProperty $desk PreferredUILanguages -Type MultiString -Value 'ru-RU'
Ask 'registry'
Set-WinUILanguageOverride -Language ru-RU
Ask 'override'
$list = New-WinUserLanguageList ru-RU; Set-WinUserLanguageList $list -Force
Ask 'list'
Get-ItemProperty $desk | Select-Object PreferredUILanguages, PreferredUILanguagesPending, MultiUILanguageId | Format-List
if (Get-Command Install-Language -ErrorAction SilentlyContinue) { 'Install-Language is there'; Get-InstalledLanguage | Format-Table } else { 'no Install-Language' }
Get-Process | Where-Object MainWindowTitle | Format-Table Id, Name, MainWindowTitle
exit 0
