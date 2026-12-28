# Window

What the window costs, how it behaves, and why it draws with Slint's software renderer. Slint 1.19.1.

## What it costs

`OxiMend.exe` as people get it, with every probe and the check of the internet running. Measured 2026-12-24.

| | Budget in SPEC | Measured |
|---|---|---|
| Start to first painted window | 300 ms | 173 ms (143 to 238), the first start after the build 389 ms |
| Private memory, window open | 60 MB | 7.3 MB (7.2 to 7.6) |
| Processor time over an idle minute | 0 ms | 0 ms (0 to 16) |
| Exe | part of the 45 MB download | 11.5 MB |

Runner: GitHub `windows-latest`, image win25-vs2026 20261213.340.1, Windows Server 2025 (10.0.26100), Xeon Platinum 8573C, 2 logical processors, 8 GB, no graphics card, 100 % scale. Median (lowest to highest) of 10 starts and 3 idle minutes, `crates/app/measure.ps1`. Processor time moves in steps of about 16 ms, so 0 ms means less than one step.

The same exe on two more versions of Windows, measured 2026-12-28 by `compat` (run 52270277204): 3 starts and one idle minute each, 16 GB, no graphics card.

| | Windows 11, build 26200, on arm64 | Windows Server 2022 |
|---|---|---|
| Start to first painted window | 441 ms (380 to 475) | 111 ms (110 to 125) |
| Private memory, window open | 22.8 MB | 7.9 MB |
| Processor time over an idle minute | 0 ms | 0 ms |

The Windows 11 runner has an arm processor (Cobalt 100) and translates our x64 code, which costs time and memory. So its 441 ms, over the budget, says nothing about an x64 PC: GitHub has no x64 runner with Windows 11, and that start is still to be measured.

The exe loads 71 files, all from the Windows folder but itself. It imports no C runtime file and keeps the flag that limits its imports to System32. CI fails if either changes.

## How it behaves

- The window's thread only draws. One thread reads the hardware, the repair and the questions have their own, and all send what they learn to the page.
- `page.rs` turns events into a page, `page/question.rs` does so for questions and the model, `words.rs` turns values into text. A new event, cause or trouble does not compile without a text key, a new catalogue entry fails a test until its sheet is described there, and a key without a text in either language fails a test.
- Every place is there from the first frame, so nothing moves when an answer arrives.
- Whatever changes the PC is agreed to on the sheet at the right, which says what will change. The buttons of the page only open it, or let the worker ask in its own dialog.
- A question never comes into an open sheet, and the buttons of a sheet wait half a second after it has opened: a click or a held key that was meant for what stood there before agrees to nothing.
- The sheet shows an old value whole, however long, and names the adapter. A title says "Nothing has changed" only where that is certain.
- A close in the middle of a change waits up to 3 seconds for it. A longer one is left to the journal, and the next start tells about it and asks what to do.
- It opens at 840x560, which fits a 1024x768 screen: a PC without its video driver shows no more.

## The question

The field and the button "Find the cause" stand on top, as in the look the owner chose.

- One question at a time. While it runs, the field is off, the card on top says in plain words what is being looked at, and "Stop" stands where the second button always is. The marks of the way to the internet stay.
- The answer opens on the sheet by itself, but never into an open one: then it waits on the card. "Close" on the sheet keeps it there, "Close" on the card ends the matter.
- Three kinds of answer. A change opens the sheet of the network repair, see ARCHITECTURE "Agent". Steps are one of 20 written guides, with "It helped" and "It did not help"; when the check leads to the same guide again, the sheet says so and sends to a specialist. Otherwise the sheet lists what was looked at and what could not be read, and "Tell more" gives the field back for more words.
- Failing hardware stands before all of them.
- When a model took part, the sheet says that it can be wrong and shows its sentence under its own heading.
- The model has one quiet line at the bottom left. It opens a sheet with size, source, needs and limits, and only a button there starts the download. The same sheet has the progress, "Stop" and "Remove the model". When there is no room, the line names what is missing. Without an engine beside the app there is no line.
- A question that a crash has cut off is shown at the next start, after everything the repair has to ask.
- With the real model on the same kind of runner as above, but with 16 GB (two cores, no graphics card, run 52391593146): the first question, engine start included, took 134 s and three checks, the next one 76 s and two. The engine held 3.2 GB with the model file and was gone 300 s after the last answer. The model wrote its sentences in the language of the question.
- The field does not take the keyboard at the start, so no caret blinks in an idle window.

Slint blinks the caret for as long as a field has the focus. That took 31 to 78 ms of processor time a minute in three runs (one minute each). Slint takes the blink rate from Windows and has no setting to stop it after a while (`cursor_flash_cycle` in i-slint-backend-winit 1.19.1), so SPEC allows it as an exception.

## Which renderer

Software. Measured with a test page before the real one was built: Russian and English text, a field, a list, a button, 800x560 at 100 % scale. Median (lowest to highest) of 10 starts and 5 idle minutes. "First start" is one start, right after the build.

| Renderer | Exe, MB | First start, ms | Start to painted, ms | Private bytes, MB | Idle minute, ms | Files loaded |
|---|---|---|---|---|---|---|
| software, C runtime linked in | 8.7 | 412 | 144 (128 to 223) | 4.9 (4.9 to 4.9) | 0 (0 to 0) | 36 |
| software | 8.5 | 389 | 150 (129 to 236) | 4.9 (4.9 to 4.9) | 0 (0 to 0) | 37 |
| skia-software | 11.9 | 250 | 182 (159 to 221) | 5.8 (5.6 to 5.8) | 0 (0 to 0) | 42 |
| skia, Direct3D | 15.7 | 438 | 214 (191 to 237) | 121.4 (121.4 to 122.4) | 0 (0 to 16) | 62 |
| femtovg, OpenGL | 8.5 | does not start: needs an OpenGL 2.0 driver | | | | |
| femtovg-wgpu | 12.7 | does not start: no GPU adapter found | | | | |
| vello | 13.0 | does not start: no GPU adapter found | | | | |

- Runner: GitHub `windows-latest`, image win25-vs2026 20261213.340.1, Windows Server 2025 (10.0.26100), 2 logical processors, 8 GB, no graphics card. The processor differs from run to run: Xeon Platinum 8573C for the first row, Xeon 6973P-C for the next three, EPYC 9V45 for the last three. Compare rows only inside one of these groups.
- Rows two to four take the C runtime from Windows, because Skia does not build here with it linked in. rust-skia 0.157.0 publishes no ready-made Windows library for that case, and its own build from source fails.
- Direct3D ran on WARP, the software device of Windows, so its memory and speed on a real graphics card are not known from here.
- Private bytes probably leave out the picture buffer the window shares with Windows. The whole working set was 22 MB for software, 24 MB for skia-software and 47 MB for skia.
- Processor time moves in steps of about 16 ms, so 0 ms means less than one step. The cycle counter showed 1.3 million cycles a minute for software.

## Text

Cyrillic and Latin are clean at every size on the page. At three times magnification software and skia-software look the same. Only 100 % scale was looked at.

## Why software

- It needs no graphics driver. Three of the six did not start on the runner, which has no graphics card, and a repair app is opened on PCs whose driver is missing or broken.
- It is the smallest of those that start, and the only one of them that builds with the C runtime linked in.

Against: every pixel is drawn by the processor. A large window at 150 % scale with animation or long scrolling will cost more than Direct3D, and that was not measured. The page has no animation, and Slint lets us change the renderer without touching the pages.

Confidence: high for this kind of window, medium for 4K screens. Measure scrolling there before M6 closes.

## Repeat it

```
gh workflow run window.yml -f what=measure
gh workflow run window.yml -f what=looks
```

The numbers land in the job summary and in the artifact `measure`, the pictures of every state in the artifact `looks`. On your own PC, with nothing else in front (it opens windows):

```
cargo build --release -p mend-app
powershell -File crates/app/measure.ps1 -Exe target/release/OxiMend.exe -Out out
```

The other renderers are no longer in the tree. Commit 14cf39e builds software and both Skia ones, commit 561404b the two femtovg ones and vello.
