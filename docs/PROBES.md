# Probes

What each probe reads, which rights it needs, and what is still unproven. Types and parsing are in `crates/core/src/probe`, the Windows side in `crates/win/src/probe`.

They run in the app. The worker answers only `ProtectedProbe` of `mend_core::contract`: probes that may need administrator rights.

Every probe takes a time limit and an output limit. A read runs on its own thread: when the limit passes, the caller gets `timeout` and the late answer is dropped. A list cut by either limit, or with an item that could not be read, is `partial`. A refused or missing source says so and is never `empty`.

At the limit the read is also cancelled (`CancelSynchronousIo`), and a source whose last read still hangs is refused until that read ends. What remains: a driver may ignore the cancellation. Then one thread stays per hanging read, and Windows keeps the closed app in the process list until the driver answers. A call that waits for something other than a device, such as a name lookup, is not cancelled and ends on its own.

## Rights

Measured by `report_rights` in CI, on `main` only because it takes half a minute: the same probes as the runner's administrator and as a temporary user without administrator rights. The Security log is the control: the administrator reads it, the second user gets `access_denied`. Nothing below was refused to the second user.

| Probe | Source | Administrator needed |
|---|---|---|
| Windows build | `RtlGetVersion`, registry | no |
| Memory, physical cores | `GlobalMemoryStatusEx`, `GetLogicalProcessorInformationEx` | no |
| GPUs, driver version, problem code | device database (`CM_Get_DevNode_Property`), so the card is not touched | no |
| Free disk space | `GetDiskFreeSpaceEx`, fixed drives | no |
| Power plan | `PowerGetActiveScheme`, plan type setting | no |
| Link, addresses | `GetAdaptersAddresses`; device database for disabled adapters | no |
| Gateway | ping, then the neighbour table | no |
| System DNS, another DNS | `DnsQueryEx`, past cache and hosts file | no |
| HTTPS | WinHTTP `HEAD`, through the user's proxy or past it | no |
| Proxy | `WinHttpGetIEProxyConfigForCurrentUser`, `WinHttpGetDefaultProxyConfiguration`, policy keys | no |
| DNS settings, name rules | adapter and policy keys in the registry | no |
| VPN and TUN adapters | `GetAdaptersAddresses`, route table | no |
| Hosts file | the file in the folder the registry names | no |
| What Windows thinks of the connection | `GetNetworkConnectivityHint`, looked up at run time: `unsupported` before Windows 10 2004 | no |
| Company management | domain, Entra and MDM join functions | no |
| System and Application logs, hardware events | `wevtapi` | no |
| NVMe health | `IOCTL_STORAGE_QUERY_PROPERTY`, drive opened with no access rights | no |
| SATA failure prediction | `IOCTL_STORAGE_PREDICT_FAILURE`, same handle | no, read on one real PC |
| SATA attributes | from the same answer, else `SMART_RCV_DRIVE_DATA` | no, read on one real PC; the second request needs read and write access to the drive, so a driver that leaves the attributes out of the first answer may take an administrator |
| Load, clock, limits, thermal zones | performance counters | no |
| Power mode | `PowerRegisterForEffectivePowerModeNotifications`, looked up at run time: `unsupported` before Windows 10 1809 | no |
| Start-up entries | Run and RunOnce keys, policy lists, start-up folders | no |

`HKCU` and the user's proxy belong to whoever runs the probe. Run those in the app, not in the worker: another person's administrator account may have approved the prompt.

## Who made a setting

| Origin | Proxy | DNS server | Tunnel |
|---|---|---|---|
| `policy` | set or locked by policy | set by policy | |
| `automatic` | | handed out by the network | |
| `on_purpose` | something listens there | the server answers | it is up |
| `leftover` | on this PC, every connection refused, every part of the setting understood, PC not managed | on this PC, no answer, PC not managed | never |
| `unclear` | everything else, any refused source included | the same | it is down, or it is an unknown adapter without hardware that carries internet traffic or names DNS servers |

A repair may remove a `leftover` and has to ask about the rest. Hosts entries carry no origin: the file does not say who wrote a line.

VPN clients that pose as an Ethernet card are known by the words in their description (`VPN_CLIENTS`). A dialled line is a VPN or a provider's PPPoE line by the device type that `RasEnumConnections` gives for it.

A start-up entry whose name holds a zero character is marked `hidden`: Windows starts it, Registry Editor does not show it. An entry too large to read is listed without its command.

## What leaves the PC

- A ping to the gateway, from the address of its own adapter.
- A lookup of `www.microsoft.com` at the system's DNS servers and at `1.1.1.1`. The network repair also asks each DNS server that somebody set by hand.
- A `HEAD` request to `learn.microsoft.com` and `cp.cloudflare.com`. Two sites, because one of them being slow or blocked must not read as a broken network.
- A lookup of the name of each proxy and script host in the settings, and a connection attempt to it.
- What Windows does on its own for the HTTPS request through the user's proxy: with automatic detection on, a search for a proxy in the local network (WPAD, over DHCP and DNS); with a script set or found, its download and the lookups the script makes.
- What Windows does on its own to check the sites' certificates: it may fetch its lists of trusted and revoked certificates and a missing intermediate one.
- Lookups of the two site names.

## What the runner could not show

- SATA drives, drives behind a RAID driver or a USB bridge. SATA is read on a real PC, see Rights. The runner's drives are NVMe on some days and virtual SCSI on others; the NVMe log was read on the first kind.
- Thermal zones: a virtual machine has none.
- Real hardware events. The test writes a display event itself; WHEA events are covered by the query and the id table only.
- A sleeping GPU, a battery, Wi-Fi, a managed PC.
- A connected VPN and a PPPoE line. The descriptions of VPN adapters come from support pages of their vendors and users, and that a dialled adapter bears the name of its connection is an assumption: if it is wrong, the line reads as `unclear`, never as a leftover.
- A sleeping SATA drive. Before the SMART question the probe asks Windows whether the drive is switched off and answers `asleep`. A drive that parked itself by its own timer is not seen by Windows, and the question may spin it up.
- A driver that ignores the cancellation.
- Windows 10. The runner is Windows Server 2025.

These need the read-only run below.

## Cost

`report_passport_cost` in CI run 51436451152, runner image `win25-vs2026` 20261213.340.1, one physical core, 8 GB of RAM, nothing running beside it:

| | Release build | Debug build |
|---|---|---|
| First passport | 0.76 s | 0.98 s |
| Second passport | 0.99 s | 1.00 s |
| Private memory before, after, at the peak | 1.8, 3.4, 4.0 MB | 1.7, 4.0, 4.2 MB |

Each step alone, release build: gateway 799 ms, HTTPS 17 ms, each DNS check 9 ms, link and addresses 2 ms each, every other fact under 0.5 ms. The steps run side by side, so the gateway is the whole wait; a router that answers pings at once takes less, and the runner's seems not to. The debug build runs in every CI run; the release numbers were taken once, because they cost a second build.

An earlier run gave 2.06 s for the first passport. It ran beside the test that sets a dead proxy.

## On a real PC

Reads everything and prints it. Changes nothing in Windows; Cargo writes to `target`. From the repository folder, in PowerShell without administrator rights:

```powershell
$env:RUSTUP_TOOLCHAIN = 'stable'; $env:CARGO_BUILD_JOBS = '4'
cargo test --locked -p mend-win --test probe_report -- --ignored --exact real_pc --nocapture
```

The output holds names, addresses and log texts of that PC. It stays there.
