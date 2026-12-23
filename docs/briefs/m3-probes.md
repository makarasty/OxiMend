# M3. Probes

Build milestone M3 of OxiMend: the probes that read a PC and change nothing.

Read `docs/briefs/README.md` first. Branch: `work/m3-probes`.

Your folders: `crates/core/src/probe` (output types and pure parsing) and `crates/win/src/probe`, plus tests named `crates/win/tests/probe_*.rs`. You may add `windows-sys` features in `crates/win/Cargo.toml`. Do not touch the rest of `crates/core`.

Rules for a probe: it takes a time limit and an output limit, returns `Answer`, never blocks past its limit, never wakes a sleeping GPU, and never needs elevation unless Windows refuses it without. No WMI where a direct API exists; no PowerShell or other child process.

Order, each its own commit:
1. Passport: Windows build, free and total RAM, physical cores, GPUs with driver version, free disk space, power plan.
2. Network steps as separate probes: link, address (including 169.254), gateway, system DNS, another DNS, HTTPS, plus proxy settings (WinINET and WinHTTP), hosts file entries, VPN and TUN adapters. The app must be able to tell a setting made by a company policy or on purpose from a leftover.
3. System and Application logs through `wevtapi`, newest first, levels 1 and 2 by default, as `LogEvent`. WHEA and display driver events by provider and id together; check every id and provider against a primary source and cite it.
4. NVMe and SATA health through `DeviceIoControl`, opened with no access rights first. Parse raw buffers in `core` against invented fixtures, including short and corrupt ones.
5. Throttle facts and start-up entries.
6. A table in `docs/PROBES.md`: source, needs elevation or not, what the runner could not show. Measure it under a second, temporary user without administrator rights, not under the runner's administrator.
7. Time and memory of the whole passport, printed by a test, with the runner named.

Fixtures are invented. Never commit real output, not even the runner's.

Done when: every "Done when" line of M3 holds except the read-only run on a real PC, which is done after the review (give the exact command for it), CI on your last commit is green, and the report names each line with its test.
