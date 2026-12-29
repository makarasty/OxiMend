# Decisions

The project started from a long design brief. Before any code was written, its claims were checked against vendor documentation, policies and source code (2026-12-23). This file records what changed, the case for and against, how sure we are, and what would change our mind. Points of the brief that are not listed here were kept as they were; the table at the end shows where each part went.

Two independent reviews of the design the same day changed D4 to D8, D14, D19 and the CI. Their findings are folded in below.

Confidence means: **high** is a primary source or a proof from the design itself, **medium** is a primary source plus inference, **low** is a judgement that needs a test.

## D1. The name is OxiMend, for now

The brief says `pc-doctor`. PC-Doctor, Inc. sells PC diagnostic software under that name, with a US trademark registered in 1998. A store listing under it would be asking for a takedown.

- Against: OxiMend is new and nobody knows it.
- Confidence: high that the old name is out, low that the new one is clear. Web and GitHub searches found no clash; trademark registers were not searched.
- Changes if: a register search or the Store name reservation fails. The name lives in the app crate and the docs; library crates are called `mend-*` so a rename stays small.
- Source: https://www.pc-doctor.com

## D2. Microsoft Store is the target, Steam is a question to Valve, the App Store is out

- **Mac App Store: impossible.** Apps must be sandboxed and may not ask for root (guideline 2.4.5), and this app repairs Windows. We borrow its bar: accurate claims, nothing left running, no start-up entry without consent.
- **Microsoft Store: yes, as a signed EXE or MSI.** MSIX is out: Microsoft says apps that need elevation for any part of their functionality won't be accepted as MSIX. For EXE and MSI, policy 10.2.9 asks for every PE file signed, a silent install, and a full offline installer.
- **Steam: open.** Valve lists the categories of non-game software it takes, and system utilities are not among them. Older utilities are live there, which proves nothing about a new one. Ask Valve before paying the fee.

- Against: an EXE listing means we pay for a certificate and host the installer.
- Confidence: high on the rules, low on what a Steam reviewer would say.
- Sources: https://developer.apple.com/app-store/review/guidelines/ , https://learn.microsoft.com/en-us/windows/msix/desktop/desktop-to-uwp-prepare , https://learn.microsoft.com/en-us/windows/apps/publish/store-policies , https://partner.steamgames.com/doc/gettingstarted/onboarding

## D3. No automation of Google's pages

The brief sends hard questions to Google AI Mode through a sideloaded browser extension that reads the answer out of the page, with selectors updated from a server.

- For dropping it: Google's terms forbid automated access that goes against robots.txt, and robots.txt disallows `/search`, where AI Mode lives. The user's own Google account carries the risk. The extension needs developer mode in the browser. An unsigned app that unpacks an extension, registers a native host and reads physical drives also looks like malware to a scanner.
- Against: this was the free answer to new and rare problems. A small local model with a fixed index will be weaker there, and copy and paste is slower.
- Instead: (1) an offline index of error codes and known issues built from Microsoft's CC BY documentation; (2) an optional lookup on Microsoft Learn's public MCP endpoint that sends only codes and module names; (3) "Ask the web", which shows the redacted question, copies it, opens the site the user picks, and accepts a pasted answer as untrusted text.
- Later, if wanted: signing in to an AI provider through its official flow. Gemini's API is a poor fit: its terms say it is not for consumer use, and in the EEA, Switzerland and the UK an app may use only the paid tier.
- Confidence: high.
- Sources: https://policies.google.com/terms , https://www.google.com/robots.txt , https://ai.google.dev/gemini-api/terms , https://learn.microsoft.com/en-us/training/support/mcp-faq

## D4. The elevated worker owns the pipe and asks for consent itself

The brief has the normal-rights UI create the pipe, and the worker check the UI's PID and path.

- A pipe server can impersonate its client unless the client forbids it, and here the client would be the administrator.
- PID and path checks do not stop code injected into the real UI, which any program of the same user can do.
- So the worker is the pipe server. The pipe admits only the launching user, one connection, no remote clients. The UI compares the server's PID with the process handle it got from the launch.
- Before any change or undo, the worker draws its own confirmation window with the real list of changes. Windows keeps programs with normal rights from sending clicks to an administrator's window. That raises the bar for a hijacked UI; it does not prove that a person clicked.
- The worker is a separate exe. The brief wants one file with three modes, but then everything the window links to would load as administrator.
- Against: the window is a plain system dialog, less pretty than the rest of the app, and the portable zip holds two exes.
- Confidence: high on impersonation, medium on the whole scheme until the tests in ROADMAP M2 pass.
- Source: https://learn.microsoft.com/en-us/windows/win32/ipc/impersonating-a-named-pipe-client

## D5. Undo data for system changes lives where only administrators can write

The brief keeps the undo journal, registry backups, quarantine and helper programs in `%LOCALAPPDATA%`, and the elevated worker reads them back.

- Any program running as the user could edit the journal and have the administrator write it into the registry, or swap a helper program before it runs. That is a privilege escalation hole.
- System changes are journalled in `%ProgramData%\OxiMend`, created by the worker with a protected ACL. It checks the owner and the access list of the folder and of what is in it, and the final path of every file it opens, because a junction can sit anywhere in a path.
- Only administrators can read the journal. At first users could, and that let any of them block it: a program that opens a file without sharing, or locks a part of it, needs no more than read access. The lock is a file of its own for the same reason.
- Quarantine copies a file and deletes the original. A move keeps the file itself, and a handle that may change permissions, or a writable mapping, keeps working after it. For a move: it is quicker and keeps alternate data streams. Files with such streams are refused, so nothing is lost unseen.
- Changes to the user's own settings run without elevation and keep their journal in `%LOCALAPPDATA%\OxiMend`. Nothing there crosses a privilege boundary.
- This also fixes a second bug: when another person's administrator account approves the prompt, `HKCU` in the worker is that person's.
- Against: undoing a system change needs another UAC prompt, and the app needs a readable copy of the journal to show it.
- Confidence: high. Tests under a second user cover each of these points.
- Source: https://www.microsoft.com/en-us/msrc/blog/2025/06/redirectionguard-mitigating-unsafe-junction-traversal-in-windows

## D6. Named settings instead of "write to an allowed registry branch"

The brief lets the model write values under allowed branches, `Services` included, with a list of forbidden ones.

- Whoever can write `Services\<name>\ImagePath` can run any program under that service's account, often SYSTEM. A list of forbidden paths will always miss one.
- Every change is an entry in a catalogue compiled into the app: exact key, value type, permitted values, how to check it, how to undo it. The model picks an entry and one of its permitted values. It never supplies a path, a command line or free text to the worker. Things that exist only on one PC, such as a network adapter, are named by a token the worker handed out itself.
- The same rule covers services, power settings, quarantine folders and start-up entries.
- Against: a fix that is not in the catalogue cannot be applied by the app. The catalogue has to grow with real cases.
- Confidence: high.

## D7. Expert commands are shown, never run

The brief has a "red card": the model proposes a rare command, the app parses it, warns, waits three seconds and runs it as administrator.

- That hands an administrator shell to text a model wrote, possibly after reading a web page. Splitting it into tokens does not tell a safe `bcdedit` from one that stops the PC from booting. It also undoes D6.
- Showing a composed command with a copy button only moves the danger into the user's hands: hidden instructions in a pasted answer could end up there too.
- So commands come from a reviewed list inside the app, each with an explanation and whether it can be undone. The model may pick one. Its own text is shown as text.
- Against: a rare fix that nobody has reviewed yet stays a description. The list grows with real cases.
- Confidence: high.

## D8. Cancel means something different for each task

The brief puts DISM, SFC and winget in a job object and promises that cancelling kills the whole tree.

- A job covers child processes. Servicing runs in Windows services outside it, so the promise is false, and Microsoft warns against interrupting SFC.
- Each task declares its cancel type: at once, at the next safe point, or not at all. DISM is called through its API, which has a cancel event, followed by a health check. SFC cannot be cancelled, and the UI says so before it starts.
- The job object stays for our own helpers, such as the model engine.
- Closing the window follows the same rule: the worker finishes the change it is in, records it, and exits.
- Confidence: high for DISM and SFC, medium for winget.
- Source: https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/dism/dismrestoreimagehealth-function

## D9. The model engine ships with the app; only the model is downloaded

- Downloading `llama-server.exe` at run time conflicts with Store policies 10.2.2 and 10.2.9 and trips antivirus heuristics. Our build for processors and graphics cards is 18 MB zipped and 56 MB on the disk (2026-12-28, the workflow `engine`). CI builds it from a pinned commit and signs it with the rest.
- The model is data: one file, a pinned URL and SHA-256 in the source, downloaded after the user agrees to the size. The app is useful without it.
- So the signed remote manifest (Ed25519) goes too. Nothing is left in it that an app update cannot carry, and a remote switch is one more thing to attack and to explain to a reviewer.
- Against: llama.cpp security fixes become our releases, and a dead model URL needs an update. The policies do not say outright that a first-run model download is fine; ask Microsoft before submitting.
- Confidence: high on the engine, medium on the model download.

## D10. `llama-server` stays, with its doors closed

- Its defaults are open: any web page's origin is allowed and the web UI is on. We start it with the UI off, a random port, a random key passed through the environment, one slot, and no tools. It dies with the app.
- Linking llama.cpp into a child process of our own would remove the network surface. It would also mean rebuilding chat templates, reasoning limits and checkpoints, which live in the server code. We stay with the server and revisit this if its advisories become a burden.
- Confidence: medium.
- Source: https://github.com/ggml-org/llama.cpp/security/advisories

## D11. Prompt caching and thinking, as the engine does them today

- Qwen3.5 mixes linear and full attention, and its state cannot be rewound. A frozen prefix is reused only from a checkpoint, and checkpoints land at the start of user messages. We use the chat endpoint, and a test asserts that cached tokens are reported.
- The engine keeps up to 8 GB of prompt cache in RAM by default. On an 8 GB PC that alone would sink us. We cap it.
- "Fast" and "Deep" become one request each: thinking off, or thinking on with a budget and a JSON schema. The engine supports both, so the brief's trick of closing the thinking block by hand is not needed.
- Measured on 2026-12-28 with b13748: of 189,635 prompt tokens in 176 questions the engine read 153,125 from its cache, for each size of Qwen3.5. `report_cases` fails when a question after the first gets nothing from it.
- Confidence: high.

## D12. The model is chosen by our own test

- The model is **Qwen3.5 4B**, Apache 2.0, from `unsloth/Qwen3.5-4B-GGUF`, revision `e87f1764`. PCs with 12 GB and more get Q4_K_M: 2.74 GB, SHA-256 `00fe7986…ef11a4`. PCs with 8 GB get Q3_K_M: 2.29 GB, `d6981ab4…6afb95`. The owner wants a model on those too (2026-12-28), and the same model in a lighter file beats every smaller model.
- There are two sets of complaints with made-up facts. `agent-cases.txt` has 96 from one person, written on 2026-12-24 before any model or router had seen them, but the dictionary of the routes was written with them in sight. `agent-cases-new.txt` has 80, generated on 2026-12-28 from the rules of a right answer alone, without the dictionary or the instructions; a second, blind pass over them gave the same answers for 78. No real complaint is in either.
- The engine starts with `--no-repack`. By default it keeps a second copy of the weights in an order that suits the processor. Without the copy the Q4 file needs 3.2 GB instead of 4.5 and is no slower: 9.1 against 9.5 seconds on an EPYC 9V74, 14.0 against 13.7 on an EPYC 7763, which has no AVX-512.
- The files of the 4B without the copy. Q4 and Q3 ran four times each, and the lowest and the highest result are given; the others ran once.

  | File | Size | In the app, of 176 | In the app, second set, of 80 | Most memory |
  |---|---|---|---|---|
  | **Q4_K_M** | 2.74 GB | 138 to 139 | 60 to 61 | 3.2 GB |
  | **Q3_K_M** | 2.29 GB | 139 to 141 | 56 to 57 | 2.7 GB |
  | IQ4_XS | 2.48 GB | 130 | 54 | 2.9 GB |
  | UD-Q3_K_XL | 2.44 GB | 134 | 55 | 2.9 GB |
  | UD-Q2_K_XL | 1.94 GB | 129 | 48 | 2.4 GB |
  | UD-IQ3_XXS | 1.95 GB | 125 | 49 | 2.4 GB |

- Other models, before `--no-repack`. Right first steps on 2026-12-28. "Alone" asks the model every time. "In the app" asks it only where code is not sure, as the app does. The time is the median for an answer and depends on which processor the runner got.

  | Model | File | Alone, of 176 | In the app, of 176 | In the app, second set, of 80 | Time | Most memory |
  |---|---|---|---|---|---|---|
  | none | | | 106 | 37 | | |
  | Qwen3.5 4B Q4_K_M | 2.74 GB | 130 | **142** | **62** | 9.7 s | 4.5 GB |
  | Qwen3.5 4B Q6_K | 3.53 GB | 125 | 135 | 59 | 16.8 s | 3.9 GB |
  | Gemma 4 E2B Q4_K_M | 3.11 GB | 98 | 117 | 47 | 4.2 s | 2.9 GB |
  | Qwen3.5 2B Q4_K_M | 1.28 GB | 78 | 107 | 39 | 8.1 s | 2.8 GB |
  | Qwen3.5 2B Q5_K_M | 1.44 GB | 78 | 106 | 37 | 5.1 s | 1.7 GB |
  | Qwen3.5 2B Q6_K | 1.57 GB | 72 | 103 | 36 | 5.3 s | 1.8 GB |
  | LFM3 1.7B Q8_0 | 1.85 GB | 85 | 105 | 39 | 9.2 s | 2.1 GB |
  | LFM3 1.7B Q4_K_M | 1.10 GB | 73 | 100 | 34 | 5.8 s | 2.0 GB |
  | Ministral 3 3B Q4_K_M | 2.15 GB | 40 | 94 | 33 | 7.3 s | 4.0 GB |

- For the 4B: with it the app is right in 25 more of the 80 cases that nothing was tuned on. Q6 is slower, larger and no better. Against it: a question takes 9 to 17 seconds on two cores.
- Against a small model: the 2B adds 2 cases of 80, which is noise, and LFM3 adds 2 under a licence that ends at 10 million dollars of revenue. Gemma adds 10 to 14, but it needs more disk than the 4B and never once chose written steps, 0 of 40. It would be worth another look if the app took the best guess of code before asking: 57 of 80 that way, while the 4B falls from 62 to 58.
- What the 4B is bad at: things no check can see, such as sound, a printer, a password or a spilled drink. It chose the right steps in 17 of 40 cases. No model proposed a wrong change where the app would have asked it.
- The same file on another processor gives other answers: the 4B had 71 and 73 right of the first 96, Gemma 98 and 105 of all 176. A difference of a few cases means nothing. A second run of the 4B on the same kind of processor gave the same 130 and 142.
- A two-bit Gemma 4 E2B for phones got 9 of 96 and was dropped after the first run.
- Measured by `.github/workflows/models.yml`, runs 52297264487 (first set), 52302147513 (both sets, the table), 52311874267 (four of them again), 52328249139 and 52340633826 (the files of the 4B), on `windows-latest` with 2 cores and 4 threads, engine `llama-server` b13748, the switches of `process.rs`. Memory is the peak of the working set with the file mapped in.
- The model needs 3.5 GB of free RAM for Q3 and 4 GB for Q4: the measured peak of 2.7 and 3.2 GB and 0.8 GB to spare. SPEC asked for 6 GB before, which a PC with 8 GB rarely has free. The owner changed it on 2026-12-28. Against it: less is left for other programs, and no real PC with 8 GB has tried it.
- Confidence: high that the 4B is the best of these, medium on how often it is right for real people.

## D13. A GPU has to prove itself with a long prompt

- There is an open report of AMD Vega integrated graphics running about 30 times slower with flash attention past roughly a thousand tokens, on the head size these models use. A 250-token test, as in the brief, would pass there.
- The check uses more than 1,500 tokens and looks at the output and the speed. The result is kept per GPU and driver version. Any crash or device loss moves that GPU to the CPU.
- The bar is relative: the same step as the processor in at most four fifths of its time. For: it needs no table of cards, and a card that wins little is not worth its risk. Against: the check costs the time of the processor too, about a minute, so it runs only when nobody waits.
- The engine loads every backend file it finds, also with `--device none`, and the Vulkan one wakes the graphics driver. The file therefore lies in a folder of its own that a run on the processor never sees (`ggml_backend_load_best` in `ggml-backend-reg.cpp` of b13748).
- The question of the check has 2,089 tokens with Qwen3.5 4B Q3. The processor of a GitHub runner (two cores) starts and answers in 42 s (run 52383499797).
- The first real card failed the check of the first version for no fault of its own (2026-12-29): an NVIDIA card with 12 GB, driver 617.42, beside a desktop processor with eight cores, Windows 11, Q4. The card had only the time of the processor, spent it building the programs of the engine, was cut off, and the second try began with the same. Now the first try may take a minute longer.
- What the card is worth there: engine started by hand with the arguments of the app, 1,494 tokens in and about 20 out. Processor 7.9 s. Card 8.7 s the first time, 1.0 s after the next start, 0.6 s for a second question. In the window the same question took 57 s on the processor, with a compiler running beside it, and 5.3 s on the card, engine start included. In that run the first try took 37 s with the start, so the minute is no luxury.
- The graphics inside the same processor needed 38 s and 32 s for the question by hand and is rightly refused.
- Confidence: high that the short test is too short, medium that this one is enough. One real card so far. Our file for graphics cards was run once on Vulkan in software (llvmpipe 26.3.3, GitHub run 52385057572): it is found only from its own folder and gives the same answer as the processor.
- Source: https://github.com/ggml-org/llama.cpp/issues/34519

## D14. No sensor drivers, no HWiNFO, no stress test

- HWiNFO's free version is for non-commercial use, and its shared memory switches off after 12 hours. LibreHardwareMonitor needs a kernel driver from another vendor, which the Store does not allow as a dependency and anti-cheat software has blocked.
- We read what Windows gives us: drive health, hardware error events, performance counters, throttle limits, GPU driver libraries where present. CPU temperature will often be missing. The app then says it does not have enough evidence instead of calling the hardware fine.
- The brief's ten-second load test relies on a temperature cut-off. Without a trusted sensor there is no cut-off, so there is no load test. The passive recorder stays: the user starts it, plays or works, and it writes counters.
- Against: competitors with a driver will show more numbers.
- Confidence: high.
- Source: https://www.hwinfo.com/licenses/

## D15. Crash dumps: our own small reader, and careful wording

- The Rust crate for kernel dumps does not read the small dumps Windows writes by default, so we parse the documented fields ourselves: stop code, parameters, driver list. Which dumps a normal PC really has is checked first.
- Scanning the raw stack for a third-party driver is a hint. The app says "possibly involved" and shows why.
- No symbol downloads: Microsoft's licence for its symbol server covers debugging your own software.
- Confidence: high on the crate and the licence, low on how often the hint is right. M9 measures that on synthetic dumps.

## D16. Removing an update goes through DISM

`wusa /uninstall` fails for combined packages, which is what cumulative updates are now. The worker finds the installed package identity and removes that. Some updates cannot be removed, and the app says so before offering it.

- Confidence: high.
- Source: https://support.microsoft.com/en-us/servicing/os/windows-11/2023/04/april-11-2023-kb5025239-os-build-22621-1555

## D17. Screenshots wait for a spike

Microsoft lists the built-in OCR among the APIs that need package identity, which an EXE install does not have, and it reads only languages installed in Windows. M8 tests it on a clean machine first. If it fails, the choice is between a bundled OCR engine and the vision part of the model. The engine takes the vision file only at start, so using it means a restart of the engine.

- Confidence: medium.

## D18. Slint window, no terminal UI, no async runtime

- People with a broken PC should not meet a terminal. Slint has one stack for look, accessibility and Russian text, and its licence allows a closed or paid desktop app with an attribution. A third-party test showed egui and Slint using about the same memory, so memory does not decide this.
- One window, one worker, one engine and rare downloads fit threads and channels. An async runtime would add size and start-up work for nothing. If cancelling pipe reads turns ugly, this is the first thing to revisit.
- The software renderer, because it needs no graphics driver and costs the least. WINDOW has the numbers of the program and of six other renderers. Against: scrolling on a 4K screen is not measured.
- Confidence: high for this window, medium for a 4K screen.

## D19. Installed first, portable second

- The Store needs an installer, and Program Files protects the exe that later runs as administrator. In a Downloads folder any program of the same user can replace it.
- The portable zip stays, because a broken PC often cannot install anything. Its remaining risk is written down in ARCHITECTURE.
- Against: two packages to test.
- Confidence: high.

## D20. Smaller corrections

| Brief | Now | Why |
|---|---|---|
| Whole start-up scan within 100 ms | The window paints first, results arrive as they come | A network check alone can take seconds |
| `10.x.x.x`, `192.168.x.x` and `169.254.x.x` masked | Also `172.16/12`, `100.64/10`, IPv6, MAC addresses, Wi-Fi names, computer and account names outside paths | The brief's list leaks them |
| A repeated tool call is always blocked | A check is blocked until something changes on the PC, a conclusion only until the person has spoken | Checking a fix means running the same probe again, and "not enough evidence" may be right again after new words |
| One undo file, rewritten | Append-only journal, flushed before each change, one writer at a time | A power cut or a second copy of the app must not lose the undo |
| Undo data tied to the current version | Every record holds the full target, old and new value | An update that drops an entry would make old changes permanent |
| Undo restores the old value | Undo first checks that the value is still the one we wrote | Otherwise it destroys a later change by someone else |
| Event IDs alone | Provider and ID together | Several sources use ID 1001 |
| UAC for diagnosis | Try without it, ask once, only for what was refused | Fewer prompts |
| Chrome extension, native host mode | Gone with D3 | |

## D21. Our own lines for HTTP to the engine

The app asks one server on the same PC one question at a time, and the answer comes with its length. Measured on 2026-12-24: the same small program for each way, release profile of this repository, Rust 1.100.1 on the Linux runner of CI (run 51639632403, commit 64d6eab, `scripts/measure-http.sh` there).

| Way | Adds to the program | Crates | Lines | The word `unsafe` | Last release |
|---|---|---|---|---|---|
| Our own | 23 KB | 0 | 159 | 0 | |
| minreq 3.0.0 | 109 KB | 1 | 2,557 | 0 | 2026-06-15 |
| ureq 3.6.0 without TLS | 352 KB | 10 | 78,251 | 356 | 2026-12-05 |

- WinHTTP, which the probes use, was not measured: it would add next to nothing, but every call is `unsafe`, and a question that can be stopped needs its asynchronous half.
- attohttpc and tinyhttp are out by their licences, MPL and GPL.
- For our own: smallest, and it looks every 10 ms whether the question was stopped. Both libraries only have a time limit.
- Against: we maintain a parser. It reads one kind of answer from a program that we ship at a pinned version, refuses everything else, and has a table of broken answers in `engine_http`.
- Confidence: high. Windows sizes were not measured; the order would have to turn round to matter.
- Changes if: answers are to be streamed word by word. Then minreq is the next choice.

## Where each part of the brief went

| Brief | Now in |
|---|---|
| 1. Idea and principles | SPEC "Product"; the online half changed by D3 |
| 2. Stack and files | ARCHITECTURE "Crates", "Files"; D9, D18, D19 |
| 3. Signed manifest | Dropped, D9 |
| 4. Two processes, pipe, jobs | ARCHITECTURE "Processes", "Pipe"; D4, D5, D8 |
| 5. First scan, offline network repair, tiers | SPEC "First minute", ROADMAP M3 and M4 |
| 6. GPU, CPU and Vulkan safety | ARCHITECTURE "Engine"; D10, D11, D13 |
| 7. Hardware gate, sensors, BSOD | SPEC "Hardware verdict", ROADMAP M3 and M9; D14, D15 |
| 8. Vision and Russian routing | ROADMAP M5 and M8; D17 |
| 9. Agent loop and guard | ARCHITECTURE "Agent"; D11, D20 |
| 10. Policy, building blocks, undo | ARCHITECTURE "Changes"; D5, D6, D7, D16 |
| 11. Browser bridge, sanitiser | D3; sanitiser in SPEC "Privacy" and M1 |
| 12. Risks and non-goals | SPEC "Will not do" |
| 13. Stages | ROADMAP |
| 14. Working rules | AGENTS.md |
