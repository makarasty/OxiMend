# Roadmap

One milestone, one or more branches. A milestone is done when its checks pass in CI and the numbers it promises are written down. Nothing later starts by weakening something earlier.

## M0. Skeleton

Workspace, rules, CI on Linux and Windows.
Done when: both CI jobs are green and the release exe prints its version on a Windows runner.

M1 to M3 run side by side and touch separate folders: M1 owns `crates/core` except `src/probe`, M2 owns `crates/worker` and `crates/win/src/worker`, M3 owns `src/probe` in both crates.

## M1. Rules

Catalogue types and policy, plan and message types, journal with recovery and undo, guard, sanitiser, log folding, the hardware verdict rule. First catalogue entries are the ones M4 needs, for the user's settings and for the system.
Done when:
- a plan with an unknown id, a value outside the permitted set, a stale token or the wrong scope is refused, each by its own test;
- the JSON of every message and journal record is fixed by a snapshot test;
- a property test stops the journal after every record and inside the last one, and recovery never loses a flushed change or invents one;
- after an undo interrupted half-way, the next start records it as done if the old value is back; if ours is still there, it asks and finishes only on a yes. Undo refuses to overwrite a value it did not write;
- a record written by an older version, with an entry that no longer exists, can still be undone;
- the sanitiser passes a table of Russian and English paths, addresses, tokens and names, and running it twice changes nothing;
- hundreds of repeated log lines fold into a few with counts.

## M2. Worker boundary

Launch, pipe, the checks on both ends, confirmation dialog, protected folder and lock, idle exit, exit when the app is gone. Messages are only hello and ping until M1 lands. The other administrator's approval is the largest unknown, so it comes first.
Done when: every rights test in ARCHITECTURE passes on the Windows runner under a second, temporary user, and killing either side at any point leaves no process behind.

Then, on top of M1: executors for registry values, hosts, DNS, adapter restart, the WinHTTP proxy, DNS cache and Winsock, plus the app's own executor for user settings. Executors for services and file quarantine come with the first catalogue entry that needs them.
Done when: killing the worker after `prepared` leaves a state that recovery explains, and apply plus undo restores the exact bytes for everything labelled as undoable.

## M3. Probes

Passport, network steps, System and Application logs, WHEA and display events, NVMe and SATA health, power plan, throttle facts, start-up entries.
Done when: each probe has a time limit and an output limit and marks a cut result as partial; raw buffers are parsed in `core` against made-up fixtures; each probe runs without elevation where Windows allows it and reports `access_denied` where it does not; a table in the docs says which is which, measured under the second user; and one read-only run on a real PC fills in what the runner has no hardware for.

## M4. Network repair

The guided repair from SPEC "First minute", with a first one-page window. No model. It starts with a spike that measures memory, start-up and Russian text with each Slint renderer; the owner picks the look.
Done when: CI breaks the proxy, the hosts file and the DNS setting on the runner, and the repair finds each, fixes it, proves it and undoes it. A PC with a proxy set on purpose is left alone.

This is the first version worth giving to a person.

## M5. Model

Engine build from a pinned commit, start and stop, GPU check, schema per phase, agent loop, Russian routing, model download. Two parts: first everything that a stand-in engine can prove, then the real engine, its build, the download, the GPU check and the choice of a model.
Done when: the test set of DECISIONS D12 has numbers for each candidate, the winner is chosen by them, cached tokens are asserted, a killed engine does not lose the session, and the idle engine is gone after 5 minutes.

## M6. Window

The full Slint interface in Russian and English, including a way to report an answer of the model. The owner sees two or three looks before one is built.
Done when: SPEC budgets are measured and written down, keyboard and screen reader checks pass, and people who have never seen the app finish the main tasks.

## M7. Package and sign

Installer, portable zip, signing, updates, licences, privacy policy, Store listing, uninstall and "Remove my data".
Done when: a clean VM installs silently, runs, updates and uninstalls, every PE file is signed, and Microsoft Defender reports nothing.

Needs from the owner: a signing certificate, a Partner Center account, an answer from Valve.

## M8. Help from outside

Offline index of Microsoft documentation, Learn lookup, "Ask the web", screenshots after the OCR spike.
Done when: nothing leaves the PC without being shown first, and pasted text with hidden instructions cannot lead to anything but a catalogue proposal.

## M9. Crashes and load

Small-dump reader, passive recorder, GPU vendor libraries that do not wake a sleeping card, system file and component store repair, update removal, runtimes.
Done when: the dump reader survives fuzzing and its hit rate on known dumps is written down.

## 1.0

All of SPEC, a test round on real broken PCs, then the Store.
