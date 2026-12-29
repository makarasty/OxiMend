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
2. The worker creates the pipe: first instance only, one instance, no remote clients, access for that SID and SYSTEM. The owner stays the default one, because another administrator's account cannot set it to the user. The pipe is labelled medium: an administrator's object is labelled high by default, and the app could not write to it. The label also keeps low-integrity programs out.
3. The app connects with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` and checks that the server PID belongs to the process it launched.
4. The worker checks that the client has the expected PID and, from the client's identification token, the expected SID. It does not open the app's process: another administrator may not be allowed to. It does not check the app's path either, since injected code would pass.

Messages are JSON, one per line, 1 MiB at most. The first carries the protocol number and the interface language, which the worker needs for its dialog and cannot read from the user's settings. An unknown or oversized message closes the connection, and so do more than 16 waiting requests.

| Request | Replies |
|---|---|
| run a probe, by an id from a closed list | the answer, which may be "access denied" or "timeout" |
| list the targets of an entry | offers with tokens, in parts that fit the limit, and how many were left out because they cannot |
| apply a plan | progress and a result with session and change id for each step, or a refusal with the step and the reason |
| undo a session, keeping the changes named | a result for each change undone, then the change it stopped at and why |
| say what the probe found after a change | nothing of its own, or a failure |
| settle a change: finish it, or leave the PC as it is | a result; the dialog comes only if there is something to write |
| cancel the request with this number | nothing of its own |

If the worker had to set aside the last line of the journal, it says so once, before any other reply but its greeting. Then it tells what became of every change that was cut short, and which changes still wait for their probe.

A cancel is not queued: it reaches the running request at once.

Requests are counted from 1 on both sides. The first message and a cancel take no number, and the app's own link refuses to send either as a request.

A new list ends the tokens of the one before, also when the list itself fails.

Each request but the first and a cancel ends with "finished". A result says what Windows reported when something went wrong. A failure says which one it is: an open change, a damaged journal, one from a newer version, a journal that cannot be written before a change, a change that came out like this and could not be recorded, a change that waits for nothing, or a restart that has to come first.

What cannot succeed is refused before the dialog: a read-only hosts file, an undo whose value somebody has changed, a finish with nothing left to write.

The worker treats every request as hostile:

- A plan and an undo both open the worker's own confirmation dialog, and nothing starts without a click there. Consent is a parameter of the worker library. The shipped exe is wired to the dialog, tests pass their own answer, and there is no switch to skip it. A yes becomes a value that only the session can make, and every executor asks for that value, so a change without a question does not compile.
- Protected probes are a fixed list with fixed output fields. None returns file contents or secrets.
- One worker at a time on the whole PC. It holds an exclusive lock on a file of its own, `lock`, for its life; a second one answers "busy" and touches nothing. The journal itself is not the lock, because whoever can read a file can also lock it.

Accepted risk: code running as the same user can make the app ask for any catalogue change, and a portable copy in a writable folder can be replaced before the UAC prompt, which then shows a different or missing publisher. Microsoft does not service same-user UAC as a security boundary, and neither can we. The dialog and the catalogue limit what such code gains.

## Changes

A catalogue entry holds an id, scope (user or system), risk, target, permitted values, preconditions, cancel type, how to verify, and how to undo. It never touches a value that could be a secret.

Some targets exist only on this PC, such as a network adapter. The worker lists them itself and hands out tokens; a plan names an entry and a token. Before applying, the worker looks the token up again.

A journal record stands on its own, so a later version can undo it even if the entry is gone: schema version, change id, session id, start of Windows, user SID, entry id, resolved target, old value, new value. "Absent" and "empty" are different values. Records are appended one per line, each behind its checksum, and flushed.

The value is on the disk before the record that says so. Windows writes the registry some seconds after a change, so each executor flushes the key first. No test proves this: that would take a power cut.

A plan ends at the first step that fails or comes with a fault.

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

- A last line that cannot be read counts as a cut write. Its bytes go to a file of their own before the journal is cut back. If the line was complete, it may have been the only record of a change, so the app tells the user. Every flushed line counts.
- A line elsewhere that cannot be read, comes from a newer version, or could not have followed the one before it stops new changes. Changes whose own records are whole can still be undone.
- Recovery reads the PC and adds records. It changes no setting.
- `prepared` alone: compare the present value with the old and the new one, then record what happened.
- `applied` alone or `needs_restart`: run the probe.
- `undo_prepared` alone: record `undone` if the old value is back.
- When a cut change and a later choice of the user would look the same, such as an adapter that is off or our value still there in the middle of an undo, it asks. The user lets the app finish or leaves the PC as it is, and until then nothing else touches that target. Leaving also closes a change whose target is gone, such as one on an adapter that was unplugged; it is recorded as `unclear`.
- A cut command that needs a restart may have begun. In the same start of Windows it becomes `needs_restart`, in a later one `unclear`.

Each executor defines its own half-done states. A registry value has none; a file move and a service restart do.

Undo runs newest first. It stops when a value is no longer the one we wrote or its target is gone, says at which change, and goes on without that change if the user agrees. What it has finished stays finished.

How the network entries work, measured on Windows Server 2025 by the tests `change_*`:

- Hosts file: written in place through one handle that lets nobody else write meanwhile, so permissions, attributes and foreign lines stay. A cut inside that write would lose lines that no record holds, so the whole old file is first copied to `backups\hosts` and flushed. The copy goes once the outcome is recorded. While it is there, a file that differs from it in more than our one line is a cut write: the app gets a question with the value `extended`, and nothing else touches the file. Finishing puts the whole old file back, after the dialog. The copy names its change in a comment on its last line. While the file is cut, a request about another hosts change is answered with the question about that one. Leaving keeps the copy as `backups\hosts-<number>`. So is a copy kept whose change is not open while the file is not whole, as after a lost record. If the rename fails, it is tried again at each request and each start. A file in UTF-16, behind a link, read-only, over 16 MiB with our mark in it, or in a folder that somebody moved with `DataBasePath` is left alone. The probe and the repair count lines with the same function, from 0.
- DNS of an adapter: an empty server list set through `SetInterfaceDnsSettings` returns the adapter to automatic. The separators of the old list come back as they were. IPv6 counts as automatic only if the adapter listens to routers and has no address set by hand, because Windows listens to them either way. An adapter that cannot be read is left out of the list; if none can be read, the answer is the error.
- The user's proxy: programs that read the registry see a new value at once. The others see it only after the two WinINet notifications, settings changed and refresh, so the app sends both. The record holds only the switch. The server and its bypass list at the time of the change are kept beside the user's journal, in a file `proxy-<change>` for each change, and undo turns the switch on only over the same two.
- WinHTTP proxy: Windows keeps one copy for 64-bit programs and one for 32-bit ones. If they differ, the setting is left alone.
- Winsock reset: foreign providers are gone at once and new programs connect without a restart. Running programs keep the old list, so the entry still asks for a restart. There is no undo.
- Commands (Winsock reset, clearing the DNS cache) get one minute. One that takes longer is left to run, since a killed one could leave half a catalogue. Until it ends, every change is refused as "still running", and the worker does not leave and keeps its lock. A command whose state Windows does not tell counts as running. A Winsock reset that was started needs a restart, however it ended.
- Adapter restart: off and on again through the device manager's own calls. An adapter that was off before is not offered. Between the two calls the adapter is off, and after a crash there the app asks.

For files, the worker opens the target without following a reparse point, then asks Windows for the final path of that handle and requires it to equal the expected one. That covers a junction anywhere in the path, which the open flag alone does not. Folders, files with a second name and files with alternate data streams are refused.

A file goes to quarantine as a copy: its bytes are written to a new private file and flushed, then the original is deleted by handle. A move would keep the file itself, and with it every handle and writable mapping its old owner still has. The copy also works between volumes. If anything fails before the delete, the original stays and the copy goes; a file that some program has mapped into memory cannot be deleted, so it is refused this way. The copy holds only the bytes. Owner, permissions and times belong in the journal record before the change.

## Files

| Where | What | Who writes |
|---|---|---|
| `%ProgramFiles%\OxiMend` | app, worker and engine | installer |
| `%ProgramData%\OxiMend` | journal, backups and quarantine of system changes | worker; only administrators can read or write any of it |
| `%LOCALAPPDATA%\OxiMend` | settings, model, journal of user changes, logs, GPU check results, the question while it lasts | app |

The worker never reads the last row.

The installer creates the `ProgramData` folder. Any user may create folders there, so somebody can get in first with the portable version. The worker trusts it only if it is a real folder, belongs to administrators or SYSTEM, and its access list lets nobody else change it. Any other folder is renamed aside by handle and a new one is made. Its permissions are never repaired in place, since the other side may hold it open. The installer has to set the same owner and access list, or its folder is moved aside too. When a program holds a file open inside such a folder, Windows refuses the rename; the worker then answers that the folder is held, so the app can explain it.

`backups`, `quarantine`, `journal` and `lock` pass the same check each time. One that fails it is refused, not moved: only an administrator can have changed it, and it may hold the only record of what to undo.

Users cannot read the journal. With read access any of them could open it without sharing, or lock a part of it, and stop every repair on the PC. The app gets a readable copy when the journal is wired in.

## Network repair

Plain code without a window. `mend_core::repair` decides, `mend_win::repair` does. The window gets values, never sentences.

| Type | Is |
|---|---|
| `Facts` | one answer per question about the network, each read on its own thread and told as it arrives |
| `Reach` | `works`, `broken` or `unknown`: the check itself could not be read |
| `Finding` | step of the way, cause with its values, certainty, origin, remedy |
| `Remedy` | `offer` a `Fix`; `ask_first`, a `Fix` that is explained and offered only when the person picks it; `nothing`. The last two say why |
| `Fix` | a catalogue entry and its targets |

`Facts` → `diagnose` → findings → `next` → offer → yes → change → `Facts` again → `judge` → the next one, or the end.

- The internet works when a site answers and the system's DNS servers do too: a site alone may come from the DNS cache. Through a proxy the site is enough, because the proxy looks names up itself; when a site opens and the way past every proxy does not, Windows has found one. "No such name" for the one name of the check while a site opens is a filter, not a fault. 407 and 502 to 504 are the proxy speaking, not the site. That includes a proxy that Windows has found by itself, when the way past it gives another answer; with that way unread nobody knows.
- Order: what can be undone, then the smaller risk, then the user's own settings, then the surer cause. That gives proxy, hosts and DNS servers, DNS cache, adapter restart, Winsock reset. The last three are guesses and come only when nothing better explains why the way past the proxy fails. A healthy PC is not repaired: when Windows itself reaches the internet (`GetNetworkConnectivityHint`) the guesses have to be asked for, and constrained access is a sign-in page, which is explained. Only a proven leftover is offered beside that page, because it keeps the page from opening too. The hint is no promise, so the Winsock reset also has to be asked for while names are found. Beside a VPN adapter, even one that is off, it has to be asked for too: some VPNs keep a part of themselves there. An adapter is not restarted unasked while a tunnel is up.
- The nearer fault comes first: without a cable, an address or a router no proxy is blamed.
- Only a proven leftover of a proxy or DNS server is offered by itself. A DNS server on this PC counts as gone only when Windows says that nobody listens at its port. A hosts line is offered when every site of the check is blocked by such lines; its finding says that the author is unknown. On a managed PC, or when that could not be read, nothing is offered by itself.
- Between the look and the change the person thinks and Windows asks for rights. Facts older than 5 seconds are read again before a change, and always before one that cannot be undone; the same fault and the same cause have to be there. After a no they are read again too. The offer names the server the look has found: when another program has set its own meanwhile, the look is repeated. What nobody can look at again is the time the worker's own question stands open; there the worker compares the old value.
- `judge`: `back` when the internet works; `fixed` when a cause that was certain is seen to be gone and something else is still wrong, so that two faults at once can be repaired one by one; `no_help` otherwise, and then the change is undone before the next offer; `unknown` when the check or the setting could not be read, and then the person decides. For the proxy of the services a working internet is no proof, because the browser does not use it: the setting itself has to be gone. A change whose check was cut short is judged at the next look: when it did help, `DidHelp` says so; when it did not, `DidNotHelp` does and offers its undo before anything else. That undo leaves the checked changes of the same session, and what comes after it is judged by new facts. A verdict that may not have reached the journal is told again as it was.
- While a change waits for a restart every run ends with `Restart` at once.
- The yes to an offer of a user setting covers putting it back when it does not help, and the offer says so. In the worker an undo has its own question; after a no there or to Windows the change stays, and `UndoDeclined` says so.
- `mend_win::repair::start` runs all this on its own thread. The window calls `Run::say` and `Run::cancel`, which never wait, and gets `Event`s. After `Ended` the thread sleeps until the person wants an undo, another look or a fix that has to be asked for. Dropping `Run` ends it after the change at hand.
- The worker starts at the first yes to a system change. What it then tells about earlier changes is settled first. Before each request that may write, the app puts a file `system-open` beside the user's journal, with the ids of the entries it is about, and removes it once the outcome is known. After an undo that ended in a fault only a new worker knows it, because the journal is looked through at its start. When it is there at the start, the app offers to let the worker look: the journal of the worker is closed to it. For a change that waits for a restart its first line is the name of that start of Windows, and otherwise empty. In a later one it says `RestartDone`: the change was finished, not cut short, and only its check is missing.
- `InEffect` lists the changes that an undo would take, by side. The worker answers `Changes` with those of the system; the app keeps the last list in `system-changes`, so it can show them after a restart without rights. `ListNotSaved` says that the file could not be written. The file decides nothing: the undo itself goes by the journal of the worker.
- A lost worker, a refusal or a no never ends the run: the reason is told, the facts are read again and the next offer comes.

## Agent

`mend_core::agent` decides, `mend_win::engine::talk` carries it out: ask the engine, make the check, write the session down, until there is an end. `mend_win::help` runs it for the window.

- `help::start` has two threads: one with the session, one with the file of the model, so a question does not wait for a download. The window calls `Help::say`, which never waits, and gets `Event`s. Each check is told twice: when it begins, and with its status and what code has noticed in it. A question that goes on after a crash first tells the results it had. Every question ends with one `Ended` or `Stopped`. A stop counts for all that was said before it and reaches a check, the engine and a question that has not begun.
- A check of the agent is one probe, or a few, with 15 seconds for each. After a stop nobody waits for it.
- Without an engine or a model everything runs the same way: clear complaints go through a playbook, the rest ends as "not understood". What a model is good for and what it costs is offered only where the engine is installed.
- `question.json` in the user's `OxiMend` folder is the session. A stop, a new question, the end of the matter and a normal close of the window delete it. After a crash the next start shows the question and asks whether to go on. `question.lock` tells a second window that the file is not its own; that one writes nothing down.
- An end that is a change goes to the network repair, once the person has pressed the button of the answer: the window picks the same fix there, the repair looks again and makes its own offer, and only that sheet can agree to it. The question is over by then.
- A card is tried (`engine::gpu::check`) after a download and whenever a question is over and no verdict is known. Whatever the person says next ends the trial, and so does removing the model: Windows deletes no file that an engine has open.

- No growing chat. The state is a small structure: facts, folded log lines, checks already done, up to five user constraints ("only the sound, leave the second disk").
- The state is a file, replaced after each step, so neither a dead engine nor a dead app loses the session. The guard is told its steps again when the file is read. The file holds the words of the person, because a session cannot go on without them: it stays in their own profile and goes with the session. What prints a session for a log prints steps and statuses only.
- Routing first: error codes, event IDs and driver names by pattern, then a keyword search over playbooks with a dictionary of the words people use (`crates/core/data/agent-words.txt`). A star in it stands for any ending; that is all the stemming there is. A short stop code without a word about a blue screen is only a hint, because other errors look the same. The model is asked only when the score is low or two playbooks are close.
- A playbook is a list of checks that code makes by itself. Then code takes the most serious thing it has noticed: failing hardware, a change that the network repair would offer unasked, written steps. When there is nothing, or the person has pasted something or told more after the last check, the model gets the facts. Without a model the best guess at a playbook is used, and the end says that the model had no part in it.
- A phase follows from the checks made, never from a text. Probing offers checks, `propose_manual_steps` and `not_enough_evidence`. `propose_change` appears once a check has found a reason for a catalogue entry, with exactly those entries; the targets come from the same finding. `propose_manual_steps` is always there, so the model is never forced to pick a wrong tool. On a PC managed by a company no change of its proxy or DNS is in the list. A change that the person declined, or that was made and did not help, leaves the list for the rest of the session, and the model is told which of the two it was.
- The model returns JSON under a schema built from the offer: a one-sentence `reason`, then `tool`, then `what`, one value out of a list. No tool takes free text. The code holds the answer against the same offer.
- The guard: the same call with the same arguments is refused. For a check that lasts until the PC state changes, for a conclusion only until the person has spoken; one retry for bad arguments; eight steps per cycle; two equal errors or three failures in a row end the cycle and hand over to the user.
- A session ends with a catalogue entry and its finding, with written steps, or with a handover that lists what was tried. A proposed change is no plan: whoever carries it out reads the facts again first.
- Logs, event messages, names of devices and pasted answers reach the model as JSON strings in a part called DATA, with every `<` escaped: the engine would read a mark such as `<|im_end|>` in them as its own. Whatever they say, the offer stays the same.
- A probe answers with data, empty, access denied, timeout, unsupported or failed. An empty answer and a refused one never look the same. A check whose parts were all refused has the status of the first refusal, and "partial" when only some were. When no check could be read, the end is "nothing read", not "nothing found".
- A log record older than 30 days is never sure and never counts as failing hardware: the drive may have been replaced. Whoever makes the check gives the time of the look, because the core has no clock.
- The data of a question has at most 6,000 characters. Log lines go first, then pasted text, then numbers; what code has noticed stays longest.

## Engine

- Started on the first question, ended after 5 idle minutes and before a heavy system repair, which holds it: no question starts it again until the repair is over. A cancel ends the process too, which is the surest way to stop a computation. `talk` looks at its own stop before each step, so a cancel between two questions counts, and the session waits where it is.
- It is asked for its health only once its own process listens at the port, so a program that has taken the port gets neither the key nor a question.
- `--no-ui`, loopback, random port, key through `LLAMA_API_KEY`, one slot, a prompt cache capped at 256 MiB, no second copy of the weights (DECISIONS D12), no page of another origin, no slot list, no network, no tools, no RPC, in a job object that dies with the app. The environment is a short list of names: `LLAMA_ARG_*` variables of the user could switch on what the command line leaves off.
- Threads equal physical cores. Context 4096.
- Free memory is checked before every start, not only before the download. Too little, and the app answers without the model and says so. A failed GPU process has to be gone before the CPU one starts.
- One question at a time; a second one is refused as busy. Loading and answering have a limit each. A dead, silent or garbled engine is ended and the same question is asked once more; after a second fault the session goes on without the model. A question that the engine refuses is not repeated.
- GPU use needs a passed check for this GPU and driver (DECISIONS D13). "Graphics card" below has the rules. Without a passed check the engine runs with `--device none`.
- The tests play the engine with `crates/win/tests/engine_support/stand_in.rs`. `engine_talk` has the command that runs the cases of D12 against a real one, and the workflow `models` runs it for each candidate.

- It is built by `.github/actions/engine` from a pinned commit of llama.cpp, with the flags of its ready-made builds, and lies in `engine` beside the app. The files of the Visual C++ runtime that it needs lie there too.
- It loads every `ggml-*.dll` in its own folder and in the current one. So its current folder is always one of ours, and the file that wakes the graphics driver lies apart, in `engine\gpu`: a broken driver cannot end an engine that runs on the processor.

## Graphics card

- The check runs once after the download, and again when the card, its driver, the model or the version of the app has changed, but never while somebody waits. The processor and the card answer the same made-up question of more than 1,500 tokens.
- A card passes when it chooses the same step and needs at most four fifths of the time. The driver builds the programs of the engine during the first long question and keeps them, so that answer may take a minute longer than the processor, and a card that was slow gets a second try with no such allowance.
- Not tried at all: a card with a device error code, one on the basic display driver, one with less memory than the model and 1 GB, and any card within 14 days of a reset of the display driver.
- A card that is only full at the moment, as during a game, is looked at again the next time.
- `gpu-check.json` says "trying" before a card gets work. If it still says so later, the card took the app or the PC down with it, and the processor does the work.
- While the engine runs on a card, the file is gone. A PC that goes down then finds none and checks the card again. The app ends its engine before it ends itself, so closing the window keeps the verdict. A card in use is not tried again.
- A card that fails in use is out until its driver changes, and the processor answers the same question.
- With several cards NVIDIA comes first, then AMD, then the rest, and the first that passes is taken. The engine does not say which one is inside the processor.
- GitHub's machines have no graphics card. DECISIONS D13 has the numbers of a real one.

## Model file

- One file from the address pinned in `crates/core/src/agent/model.rs`, into `%LOCALAPPDATA%\OxiMend\model`. Its name is ours and never comes from the server. It is neither marked nor run.
- It arrives as `<file>.part`. The final name appears by a rename, after the length and the SHA-256 were right and the bytes were flushed, so the engine never sees half a file. Later only the length is looked at: a sum over gigabytes at every start would cost seconds.
- A stop, a broken network and a full disk keep the `.part`. The next try reads it into the sum and asks the server for the rest. A file that is too long, or has a wrong length or sum, is deleted.
- An answer is checked before a byte is written: the whole file with the right length, or exactly the range that was asked for. A server that ignores the range starts the file again. There are never more bytes on the disk than the file has.
- 30 seconds without a byte, or a broken connection, and it is tried again up to five times after 1, 2, 5, 10 and 20 seconds. The count starts again when at least 1 MiB more has come. A refused certificate, a refused redirect and an answer such as 404 are told at once.
- `WinHTTP` with the user's proxy and the certificate check of Windows. Only https, and a redirect to http is not followed. No cookies, no signing in: a proxy that wants a Windows name gets none, and the answer is 407.
- The `.part` stays open while it is written, and Windows lets nobody else open it for writing. A second copy of the app gets a sharing violation.
- The app calls `Store::fetch`, which takes nothing but https. Tests reach the function behind it, with an address on the loopback.

## Hardening

- The first line of `main` limits DLL loading to System32; the linker flag does the same for static imports; the C runtime is linked in, so there is nothing to plant beside the exe. CI reads both facts from the release files, because a stray `RUSTFLAGS` would drop them silently.
- The worker forbids dynamic code, remote images and extension points, and loads only DLLs signed by Microsoft. The last rule is for a portable copy, where anybody can put a DLL beside the exe. One known way in, a folder named `OxiMendWorker.exe.local`, [works for a program with a manifest only when a developer switch is on](https://learn.microsoft.com/en-us/windows/win32/dlls/dynamic-link-library-redirection). If the dialog cannot load its library, that counts as a no.
- Where Windows has RedirectionGuard, the worker switches it on, so it does not follow junctions made without administrator rights. The path checks do not rely on it, because older versions of Windows lack it.
- No child process gets a command line built from model or web text.

## Tests

| Layer | Where | What |
|---|---|---|
| Rules | Linux, every push | `core`: tables, property tests for the journal, guard and sanitiser |
| Windows code | hosted Windows runner | real pipe, registry, services and event log; the runner is an administrator and is thrown away afterwards |
| Rights | same runner, as a second, temporary user without administrator rights | connect to another user's pipe, write to the worker's folder, read its backups, redirect a quarantine move through a junction. Each must fail, next to a twin case that must succeed |
| By hand | a clean Windows 11 VM before a release | the real UAC prompt (the runner has UAC off), approval by another administrator, installer, Store rules |
| Hardware | one real PC, read-only | drive health, hardware events and throttle facts, which a virtual machine does not have |

Every push that changes code builds the release files, walks through them and checks their imports. A push to main also starts `compat`: every test and the long walks on Windows 11 and on Windows Server 2022.

Tests never change the developer's own machine: anything that writes to Windows runs only with both `CI` and `OXIMEND_DISPOSABLE=1` set. A test saves the raw values it touches and puts back those, not the defaults.

The tests of `core` run on Linux only: it has no OS calls, and a Windows minute costs more.
