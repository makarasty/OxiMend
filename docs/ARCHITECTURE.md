# Architecture

How the app is built. SPEC says what it must do; DECISIONS says why it is this way. Sections describe the design; ROADMAP says which parts exist.

## Processes

| Process | Rights | Lives | Does |
|---|---|---|---|
| `OxiMend.exe` | normal | while the window is open | window, probes that need no elevation, the agent, downloads, changes to the user's own settings |
| `OxiMend.exe --worker` | administrator | from the first need until 5 minutes idle; the timer waits for a running task | protected probes, system changes, their undo |
| `llama-server.exe` | normal | while a model is loaded | inference |

The worker is a small target on purpose. It has no network code, no model, no Slint, and parses only its own message types.

The app never starts elevated. If someone runs it as administrator, it says why that is a bad idea and works on without a worker.

## Crates

- `crates/core` (`mend-core`): every decision. Change catalogue, policy, journal model, agent loop, guard, sanitiser, log folding, routing, message types. No OS calls, `forbid(unsafe_code)`, tested on Linux in seconds.
- `crates/win` (`mend-win`): Win32 behind safe functions. Probes, pipe, worker host, executors.
- `crates/app` (`OxiMend.exe`): the window and the wiring.

If a rule can be tested without Windows, it belongs in `core`.

## Pipe

1. The app starts the worker with `ShellExecuteExW` and `runas`, passing a random pipe name and its own PID. Neither is a secret.
2. The worker opens the parent process, reads its user SID and image path, and keeps the handle. The path must equal its own.
3. The worker creates the pipe: first instance only, one instance, no remote clients, DACL for that SID, SYSTEM and administrators.
4. The app connects with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` and checks that the server PID belongs to the process handle from step 1.
5. The worker checks that the client PID is the parent from step 2.

Messages are JSON, one per line, 1 MiB at most, with a protocol number in the first one. An unknown or oversized message closes the connection. Requests: run a probe, propose a plan (catalogue ids and permitted values), cancel, undo a session. Replies: progress, result, finished.

The worker treats every request as hostile. A valid plan leads to its own confirmation dialog, and only that click starts it.

Accepted risk: code running as the same user can make the app ask for any catalogue change, and a portable copy in a writable folder can be replaced before the UAC prompt. The prompt then shows a different or missing publisher. Microsoft does not treat same-user UAC as a security boundary, and neither can we. The confirmation dialog and the catalogue limit what such code gains.

## Changes

A catalogue entry holds an id, scope (user or system), risk, exact target, permitted values, preconditions, cancel type, how to verify, and how to undo.

Order for each change:

1. Check the plan against the catalogue and the current state.
2. Read the present value. "Absent" and "empty" are different values.
3. Append `prepared` with the old value to the journal and flush it to disk.
4. Apply.
5. Append `applied`. Run the probe. Append `verified` or `not_verified`.

At start, a `prepared` line with no follow-up means a crash or power cut: compare the present value with both the old and the new one, then tell the user what happened. Undo runs newest first and stops with a question when a value is no longer the one we wrote.

System paths are opened with `FILE_FLAG_OPEN_REPARSE_POINT`, checked and moved by handle.

## Files

| Where | What | Who writes |
|---|---|---|
| `%ProgramFiles%\OxiMend` | app and engine | installer |
| `%ProgramData%\OxiMend` | journal, backups and quarantine of system changes | worker; the ACL lets administrators write and users read; backups are for administrators only |
| `%LOCALAPPDATA%\OxiMend` | settings, model, journal of user changes, logs, GPU check results | app |

The worker never reads the last row.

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
- GPU use needs a passed check for this GPU and driver (DECISIONS D13). A recent display driver reset, a device error code or the basic display driver skips the GPU. A failure in use repeats the step on the CPU.

## Hardening

- The first line of `main` limits DLL loading to System32; the linker flag does the same for static imports; the C runtime is linked in, so there is nothing to plant beside the exe.
- The worker forbids dynamic code, remote images and extension points.
- No child process gets a command line built from model or web text.

## Tests

| Layer | Where | What |
|---|---|---|
| Rules | Linux, every push | `core`: tables, property tests for the journal, guard and sanitiser |
| Windows code | hosted Windows runner | real pipe, registry, services and event log; the runner is an administrator and is thrown away afterwards |
| Rights | same runner | a child with a normal-rights token tries to open the worker's folder, connect to a foreign pipe, and redirect a quarantine move through a junction; each must fail |
| By hand | a clean Windows 11 VM before a release | the real UAC prompt, another administrator's approval, installer, Store rules |

Tests never change the developer's own machine: anything that writes to Windows runs only with `OXIMEND_DISPOSABLE=1`, which CI sets.
