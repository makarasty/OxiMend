# M4. Network repair without its window

Build the network repair of OxiMend as plain code that a window can show later: read the facts, name the cause, offer one change, make it, check, go on or stop. No model and no user interface.

Read `docs/briefs/README.md` first. Branch: `work/m4-repair`. Your folders: a new `crates/core/src/repair` with `crates/core/tests/repair.rs`, a new `crates/win/src/repair` with `crates/win/tests/repair_*.rs`. `crates/app` belongs to the window stream (`work/m4-window`): do not touch it. Elsewhere change only what the repair cannot do without, and name it in the report.

## What it does

1. In `mend-core`, a pure function from the network answers of the probes to findings. A finding names the broken step of the way to the internet, the likely cause, how sure we are, and the catalogue entry with its target, or the reason why there is none. The rules are in SPEC "First minute" and in `proxy_origin`, `dns_origin`, `tunnel_origin`, `is_suspect`, `managed`.
2. An order of repairs, the least invasive first, that stops as soon as the internet is back. A step that did not help is undone when it can be, before the next one is offered. What cannot be undone comes last and says so.
3. A proxy, DNS server or VPN that looks set on purpose, a managed PC and an answer we could not read are explained and never offered as a repair by themselves.
4. In `mend-win`, the run: user settings through the user's own journal, system settings through the worker. The worker starts only when a system change is agreed to. Events for a window: facts as they arrive, the finding, the offer with its old and new value and whether it can be undone, progress, the result of the check. The window's thread must never wait for any of it.
5. Every reply of the contract is handled, with `still_running`, `not_recorded`, `hosts_is_writable`, a cut hosts file and a lost record among them. So are a declined elevation, a worker that dies, the person closing the app in the middle, and an unfinished change found at start.

The words for a person are short keys with values, not sentences: the window owns its texts.

Tests that change Windows need `OXIMEND_DISPOSABLE=1` and `CI`, restore what was there, and never cut the runner off from GitHub. Use the test support that exists.

Done when: a table test covers each cause, each "set on purpose", partial and refused answers, and two faults at once; on the runner a dead proxy, a hosts line that blocks a site and a wrong DNS server are each found, repaired, proven and undone through the public interface; a proxy that answers, one set by policy and a managed PC are left alone; a declined consent, a killed worker and a cancel each end in a state the person can go on from; CI on the last commit is green and the Windows job stays under 5 minutes; the report names each line with its test.
