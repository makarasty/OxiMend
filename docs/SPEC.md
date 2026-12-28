# Spec

What OxiMend does and refuses to do. The owner decides this file; code follows it. Reasons are in DECISIONS.

## Product

A Windows 10 and 11 desktop app, x64. The user describes a problem in Russian or English. The app gathers facts, names the likely cause with its evidence, proposes changes, applies the ones the user approves, checks that they worked, and can undo them.

1. Plain code does the work: collecting, filtering, safety, undo. The language model only picks the next tool and explains.
2. Everything works offline. The model is optional; without it, the scan, the guided repairs and undo still work.
3. The interface ships in Russian and English. Tool names, model instructions and logs are English.
4. No model training. Accuracy comes from clean facts, a narrow choice and strict output.

## First minute

- The window appears first. Facts fill in as they arrive.
- The passport: free RAM, physical cores, GPUs, disk space, power plan, and the network in steps (link, address, gateway, system DNS, another DNS, HTTPS).
- No internet and no model yet: offer the network repair right away. It is plain code: stuck proxy, broken hosts file, leftover VPN adapter, DNS cache, adapter restart, Winsock reset with a warning. Connectivity is checked after each step, and it stops when the network is back. On a PC managed by a company, or with a proxy, VPN or DNS that looks set on purpose, it explains and asks first: getting the internet back by breaking the way to work is not a repair.
- The model is offered when there is room for it: a small file for 8 GB PCs, which needs 3.5 GB of free RAM, a larger one for 12 GB and up, which needs 4 GB, and disk to match. Below that there is none. Size and source are shown before the download.

## Hardware verdict

Failing hardware is reported before any software repair. Each verdict is `confirmed`, `suspected`, `normal` or `not enough evidence`, with its evidence. Throttling is confirmed only when several facts agree: the power plan is not a saving one, load is above half, the clock is below base, and there is a throttle flag or high temperature. One hot reading is not a verdict. Software repair is never locked; the user is told what it can and cannot help with.

## Changes

- Only entries of the built-in catalogue can change the PC.
- Before the change: what will change, why, whether it can be undone, how long it takes, whether it can be cancelled.
- After the change: the probe that found the problem runs again. An exit code of 0 is not proof.
- Every entry is labelled "Can be undone" or "Cannot be undone". Files go to quarantine, never to deletion.
- Undo never depends on System Restore points.
- What the catalogue cannot do becomes written steps for the user. A step contains a command only when it comes from our own reviewed list. The model may choose it and explain it, never compose one.

## Privacy

- No telemetry, accounts or crash uploads.
- The network is used for the connectivity check, the model download, the update check, the optional Microsoft Learn lookup, and a repair that needs it, such as DISM. Each one is visible in the app.
- Text that leaves the PC goes through the sanitiser and is shown to the user first. It masks identity and keeps the clue: `C:\Users\<name>\` becomes `C:\Users\[USER_CYRILLIC]\`, `[USER_SPACES]`, both, `[USER_NON_ASCII]` for other alphabets, or `[USER_ASCII]`, because a Cyrillic or spaced path is often the bug. Where the end of a name is not marked, more is masked and the tag speaks for the first word. Computers and domains become `[HOST]`, network shares `[SHARE]`, Wi-Fi names `[WIFI]`, hardware addresses `[MAC]`. `169.254.x.x` becomes `[IP_APIPA_NO_DHCP]`, home ranges `[IP_LAN]`, a public address `[IP_PUBLIC]`. `127.0.0.1` stays. Keys, tokens, passwords, emails, account ids and serial numbers become `[REDACTED]`; behind a label without quotes, so does the rest of the line. Version numbers stay.
- Logs hold steps, timings and errors. The user's own words are never logged.

## Budgets

Targets until M6 and M5 replace them with measurements on a named machine.

| What | Target |
|---|---|
| Processes after the window closes | 0, except a recording the user started and a system change that must not be cut short |
| Start to first painted window | 300 ms |
| Private memory, window open, no model | 60 MB |
| Processor time, window open and idle, over a minute | 0 ms, up to 100 ms while a caret blinks in a field |
| Engine memory after 5 minutes without a question | 0, the process ends |
| Download without the model | 45 MB |

A change that makes one of these worse by more than a tenth needs a reason in its commit.

## Stores

A release must pass these before anyone submits it:

- every PE file signed; installer runs offline and silently; uninstall offers to undo the changes first. What cannot be put back (journal, backups, quarantine) stays together in one folder, and the uninstaller says where. The model and settings go with an in-app "Remove my data", since an uninstaller run by another administrator sees the wrong user folder;
- no exaggerated claims: no health score, no count of "problems found", no red alarm for a warning;
- no payment between a finding and its fix;
- live AI is disclosed in the listing, and each answer has a way to report it;
- a privacy policy that matches the section above;
- screen reader names, keyboard access and contrast checked on every page.

## Will not do

Registry cleaning, FPS boosting, removing Windows components, kernel drivers, disabling Defender, the firewall or updates, running commands written by a model or a web page, driving other companies' web pages.
