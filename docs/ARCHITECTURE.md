# Architecture

How the app is built. SPEC says what it must do; DECISIONS says why it is this way. Sections describe the design; ROADMAP says which parts exist.

## Processes

| Process | Rights | Lives | Does |
|---|---|---|---|
| `OxiMend.exe` | normal | while the window is open | window, probes that need no elevation, the agent, downloads, changes to the user's own settings |
| `OxiMendWorker.exe` | administrator | from the first need until 5 minutes idle or until the app is gone | protected probes, system changes, their undo |
| `llama-server.exe` | normal | while a model is loaded | inference |

The worker is its own small exe: no network code, no model, no Slint, and it parses only its own message types. A shared exe would load everything the window links to as administrator.

If the app itself was started as administrator, it asks to be started normally and exits. On a PC where UAC is off or the user is the built-in Administrator there is no normal start, so it carries on. The worker is still a separate process there, and every rule below still holds.

When the app closes or crashes, the pipe breaks. The worker finishes the change it is in, writes the result to the journal, starts nothing new, and exits. The app warns before closing if that will take a while, and shows the result at the next start.

## Crates

- `crates/core` (`mend-core`): every decision. Change catalogue, policy, journal, agent loop, guard, sanitiser, log folding, routing, message types, parsing of raw probe buffers. No OS calls, `forbid(unsafe_code)`, tested on Linux in seconds.
- `crates/win` (`mend-win`): Win32 behind safe functions. Probes, pipe, worker host, executors.
- `crates/app` (`OxiMend.exe`): the window and the wiring.
- `crates/worker` (`OxiMendWorker.exe`): a thin `main` over `mend-win`.

If a rule can be tested without Windows, it belongs in `core`.

## Pipe

1. The app starts the worker with `ShellExecuteExW` and `runas`. Arguments: a random pipe name, the app's PID and the user's SID. None of them is a secret.
2. The worker creates the pipe: first instance only, one instance, no remote clients, access for that SID and SYSTEM. The owner stays the default one, because another administrator's account cannot set it to the user.
3. The app connects with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` and checks that the server PID belongs to the process it launched.
4. The worker checks that the client has the expected PID and, from the client's identification token, the expected SID. It does not open the app's process: another administrator may not be allowed to. It does not check the app's path either, since injected code would pass.

Messages are JSON, one per line, 1 MiB at most. The first carries the protocol number and the interface language, which the worker needs for its dialog and cannot read from the user's settings. An unknown or oversized message closes the connection.

| Request | Replies |
|---|---|
| run a probe, by an id from a closed list | the answer, which may be "access denied" or "timeout" |
| list the targets of an entry | offers with tokens, in parts that fit the limit, and how many were left out because they cannot |
| apply a plan | progress and a result with session and change id for each step, or a refusal with the step and the reason |
| undo a session, keeping the changes named | a result for each change undone, then the change it stopped at and why |
| say what the probe found after a change | nothing of its own, or a failure |
| settle a change: finish it, or leave the PC as it is | a result |
| cancel the request with this number | nothing of its own |

Each request but the first and a cancel ends with "finished". A failure says which one it is: an open change, a damaged journal, one from a newer version, a journal that cannot be written, a change that waits for nothing, or a restart that has to come first.

The worker treats every request as hostile:

- A plan and an undo both open the worker's own confirmation dialog, and nothing starts without a click there. Consent is a parameter of the worker library. The shipped exe is wired to the dialog, tests pass their own answer, and there is no switch to skip it.
- Protected probes are a fixed list with fixed output fields. None returns file contents or secrets.
- One worker at a time on the whole PC. It holds an exclusive lock on the journal for its life; a second one answers "busy" and touches nothing.

Accepted risk: code running as the same user can make the app ask for any catalogue change, and a portable copy in a writable folder can be replaced before the UAC prompt, which then shows a different or missing publisher. Microsoft does not service same-user UAC as a security boundary, and neither can we. The dialog and the catalogue limit what such code gains.

## Changes

A catalogue entry holds an id, scope (user or system), risk, target, permitted values, preconditions, cancel type, how to verify, and how to undo. It never touches a value that could be a secret.

Some targets exist only on this PC, such as a network adapter. The worker lists them itself and hands out tokens; a plan names an entry and a token. Before applying, the worker looks the token up again.

A journal record stands on its own, so a later version can undo it even if the entry is gone: schema version, change id, session id, start of Windows, user SID, entry id, resolved target, old value, new value. "Absent" and "empty" are different values. Records are appended one per line, each behind its checksum, and flushed.

Every write names the value it expects, and the executor compares right before it writes. A setting that is already as wanted is no change. One with parts that a record cannot hold, such as a WinHTTP proxy with a script or DNS with encrypted servers, is left alone, because undo could not restore it.

| Record | Written |
|---|---|
| `prepared` | before touching anything |
| `applied`, or `needs_restart` for an entry that needs one | after the change |
| `not_applied` | when the old value is still there |
| `unclear` | when somebody else's value is there, or the user left a cut change as it is |
| `verified`, `not_verified` | after the probe ran again; after `needs_restart` only in a later start of Windows |
| `undo_prepared`, `undone` | around an undo |

Recovery at the next start, under the lock:

- A last line that cannot be read is a cut write and is dropped. Every flushed line counts.
- A line elsewhere that cannot be read, comes from a newer version, or could not have followed the one before it stops new changes. Changes whose own records are whole can still be undone.
- Recovery reads the PC and adds records. It changes no setting.
- `prepared` alone: compare the present value with the old and the new one, then record what happened.
- `applied` alone or `needs_restart`: run the probe.
- `undo_prepared` alone: record `undone` if the old value is back.
- When a cut change and a later choice of the user would look the same, such as an adapter that is off or our value still there in the middle of an undo, it asks. The user lets the app finish or leaves the PC as it is, and until then nothing else touches that target.

Each executor defines its own half-done states. A registry value has none; a file move and a service restart do.

Undo runs newest first. It stops when a value is no longer the one we wrote or its target is gone, says at which change, and goes on without that change if the user agrees. What it has finished stays finished.

For files, the worker opens the target without following a reparse point, then asks Windows for the final path of that handle and requires it to equal the expected one. That covers a junction anywhere in the path, which the open flag alone does not. It moves by handle into its own folder and sets that folder's permissions on the file, because a move keeps the old ones.

## Files

| Where | What | Who writes |
|---|---|---|
| `%ProgramFiles%\OxiMend` | app, worker and engine | installer |
| `%ProgramData%\OxiMend` | journal, backups and quarantine of system changes | worker; users may read the journal, only administrators the rest |
| `%LOCALAPPDATA%\OxiMend` | settings, model, journal of user changes, logs, GPU check results | app |

The worker never reads the last row.

The installer creates the `ProgramData` folder. Any user may create folders there, so somebody can get in first with the portable version. A folder with the wrong owner or a reparse point is renamed aside by handle and a new one is made. Its permissions are never repaired in place, since the other side may hold it open.

## Agent

- No growing chat. The state is a small structure: facts, folded log lines, checks already done, up to five user constraints ("only the sound, leave the second disk").
- Routing first: error codes, event IDs and driver names by pattern, then a stemmed keyword search over playbooks with a dictionary of Russian everyday words. The model is asked only when the score is low.
- Each phase offers its own tools. Probing offers read-only ones; offline mode has no web tool in the schema at all. `propose_manual_steps` is always there, so the model is never forced to pick a wrong tool.
- The model returns JSON under a schema, with a one-sentence `reason` before `tool`. The code checks it again.
- The guard: the same call with the same arguments is refused until the PC state changes; one retry for bad arguments; eight steps per cycle; two equal errors or three failures in a row end the cycle and hand over to the user.
- A probe answers with data, empty, access denied, timeout, unsupported or failed. An empty answer and a refused one never look the same.

## Engine

- Started on the first question, ended after 5 idle minutes and before a heavy system repair.
- `--no-ui`, loopback, random port, key through `LLAMA_API_KEY`, one slot, capped prompt cache, no tools, no RPC, in a job object that dies with the app.
- Threads equal physical cores. Context 4096.
- Free memory is checked before every start, not only before the download. Too little, and the app answers without the model and says so. A failed GPU process has to be gone before the CPU one starts.
- GPU use needs a passed check for this GPU and driver (DECISIONS D13). A recent display driver reset, a device error code or the basic display driver skips the GPU. A failure in use repeats the step on the CPU.

## Hardening

- The first line of `main` limits DLL loading to System32; the linker flag does the same for static imports; the C runtime is linked in, so there is nothing to plant beside the exe. CI reads both facts from the release files, because a stray `RUSTFLAGS` would drop them silently.
- The worker forbids dynamic code, remote images and extension points.
- No child process gets a command line built from model or web text.

## Tests

| Layer | Where | What |
|---|---|---|
| Rules | Linux, every push | `core`: tables, property tests for the journal, guard and sanitiser |
| Windows code | hosted Windows runner | real pipe, registry, services and event log; the runner is an administrator and is thrown away afterwards |
| Rights | same runner, as a second, temporary user without administrator rights | connect to another user's pipe, write to the worker's folder, read its backups, redirect a quarantine move through a junction. Each must fail, next to a twin case that must succeed |
| By hand | a clean Windows 11 VM before a release | the real UAC prompt (the runner has UAC off), approval by another administrator, installer, Store rules |
| Hardware | one real PC, read-only | drive health, hardware events and throttle facts, which a virtual machine does not have |

Tests never change the developer's own machine: anything that writes to Windows runs only with `OXIMEND_DISPOSABLE=1`, which CI sets.
