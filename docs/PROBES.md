# Probes

What each probe reads, which rights it needs, and what is still unproven. Types and parsing are in `crates/core/src/probe`, the Windows side in `crates/win/src/probe`.

Every probe takes a time limit and an output limit. A read runs on its own thread: when the limit passes, the caller gets `timeout` and the late answer is dropped. A list cut by either limit is `partial`. A refused or missing source says so and is never `empty`.

## Rights

Measured by `report_rights` in CI: the same probes as the runner's administrator and as a temporary user without administrator rights. The Security log is the control: the administrator reads it, the second user gets `access_denied`. Nothing below was refused to the second user.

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
| Company management | domain, Entra and MDM join functions | no |
| System and Application logs, hardware events | `wevtapi` | no |
| NVMe health | `IOCTL_STORAGE_QUERY_PROPERTY`, drive opened with no access rights | no |
| SATA failure prediction | `IOCTL_STORAGE_PREDICT_FAILURE`, same handle | not measured; the request asks for no rights |
| SATA attributes | from the same answer, else `SMART_RCV_DRIVE_DATA` | not measured; the second request needs read and write access to the drive |
| Load, clock, limits, thermal zones | performance counters | no |
| Start-up entries | Run and RunOnce keys, policy lists, start-up folders | no |

`HKCU` and the user's proxy belong to whoever runs the probe. Run those in the app, not in the worker: another person's administrator account may have approved the prompt.

## Who made a setting

| Origin | Proxy | DNS server | Tunnel |
|---|---|---|---|
| `policy` | set or locked by policy | set by policy | |
| `automatic` | | handed out by the network | |
| `on_purpose` | something listens there | the server answers | it is up |
| `leftover` | on this PC, nothing listens, PC not managed | on this PC, no answer, PC not managed | never |
| `unclear` | everything else, any refused source included | the same | it is down |

A repair may remove a `leftover` and has to ask about the rest. Hosts entries carry no origin: the file does not say who wrote a line.

## What leaves the PC

- A ping to the gateway.
- A lookup of `www.microsoft.com` at the system's DNS servers and at `1.1.1.1`.
- A `HEAD` request to `learn.microsoft.com` and `cp.cloudflare.com`. Two sites, because one of them being slow or blocked must not read as a broken network.
- A connection attempt to each proxy named in the settings.

## What the runner could not show

- SATA drives, drives behind a RAID driver or a USB bridge. The runner's drives are NVMe on some days and virtual SCSI on others; the NVMe log was read on the first kind.
- Thermal zones: a virtual machine has none.
- Real hardware events. The test writes a display event itself; WHEA events are covered by the query and the id table only.
- A sleeping GPU, a battery, Wi-Fi, a VPN, a managed PC.
- Windows 10. The runner is Windows Server 2025.

These need the read-only run below.

## Cost

`report_passport_cost` in CI run 51430409234, runner image `win25-vs2026` 20261213.340.1, one physical core, 8 GB of RAM, debug build, other tests running beside it: the first passport took 2.06 s, the second 0.84 s, the network steps alone 0.81 s. Private memory of the process went from 1.7 MB to 3.0 MB, 3.2 MB at the peak.

## On a real PC

Reads everything and prints it. Changes nothing in Windows; Cargo writes to `target`. From the repository folder, in PowerShell without administrator rights:

```powershell
$env:RUSTUP_TOOLCHAIN = 'stable'; $env:CARGO_BUILD_JOBS = '4'
cargo test --locked -p mend-win --test probe_report -- --ignored --exact real_pc --nocapture
```

The output holds names, addresses and log texts of that PC. It stays there.
