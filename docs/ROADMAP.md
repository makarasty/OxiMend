# Roadmap

One milestone, one or more branches. A milestone is done when its checks pass in CI and the numbers it promises are written down. Nothing later starts by weakening something earlier.

## M0. Skeleton

Workspace, rules, CI on Linux and Windows.
Done when: both CI jobs are green and the release exe prints its version on a Windows runner.

## M1. Rules (core)

Catalogue types and policy, journal with crash recovery and undo, guard, sanitiser, log folding. First catalogue entries are the ones M4 needs.
Done when:
- a plan with an unknown id, a value outside the permitted set or the wrong scope is refused, each by its own test;
- a property test cuts the journal at every byte and recovery never loses a prepared change or invents one;
- undo refuses to overwrite a value it did not write;
- the sanitiser passes a table of Russian and English paths, addresses, tokens and names, and running it twice changes nothing;
- hundreds of repeated log lines fold into a few with counts.

## M2. Worker (win)

Launch, pipe, confirmation dialog, protected folder, executors for registry values, services and quarantine, job object, idle exit.
Done when: every rights test in ARCHITECTURE passes on the Windows runner, killing the worker between `prepared` and `applied` leaves a state that recovery explains, and an apply plus undo of each executor restores the exact bytes.

## M3. Probes (win)

Passport, network steps, System and Application logs through M1's folding, WHEA and display events, NVMe and SATA health, power plan, throttle facts, start-up entries.
Done when: each probe has a time limit and an output limit, runs without elevation where Windows allows it and reports `access_denied` where it does not, and a table in the docs says which is which, measured on the runner.

## M4. Network repair, no model

The guided repair from SPEC "First minute", using M1 to M3.
Done when: CI breaks the proxy, the hosts file and the DNS setting on the runner, and the repair finds each, fixes it, proves it and undoes it.

This is the first version worth giving to a person.

## M5. Model

Engine build from a pinned commit, start and stop, GPU check, schema per phase, agent loop, Russian routing, model download.
Done when: the test set of DECISIONS D12 has numbers for each candidate, the winner is chosen by them, cached tokens are asserted, a killed engine does not lose the session, and the idle engine is gone after 5 minutes.

## M6. Window

Slint interface in Russian and English. The owner sees two or three looks before one is built.
Done when: SPEC budgets are measured and written down, keyboard and screen reader checks pass, and people who have never seen the app finish the main tasks.

M6 starts with a one-page spike that measures memory, start-up and Russian text with each renderer.

## M7. Package and sign

Installer, portable zip, signing, updates, licences, privacy policy, Store listing.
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
