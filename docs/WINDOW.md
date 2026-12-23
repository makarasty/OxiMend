# First window

What the first window costs, which Slint renderer to take, and three looks to choose from. Slint 1.19.1. Measured 2026-12-24.

## Result

Take the software renderer. It fits the SPEC budgets except in two cases: the very first start, and a blinking caret.

| | Budget in SPEC | Software renderer |
|---|---|---|
| Start to first painted window | 300 ms | 144 ms (128 to 223), the first start after the build 412 ms |
| Private memory, window open | 60 MB | 4.9 MB |
| Processor time over an idle minute | 0 ms | 0 ms, with a caret in the field 78 ms |
| Exe | part of the 45 MB download | 8.7 MB |

## Every renderer

The page is `crates/app/ui/spike.slint`: Russian and English text, a field, a list, a button, 800x560 at 100 % scale. Median (lowest to highest) of 10 starts and 5 idle minutes. "First start" is one start, right after the build.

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

## What the window loads

36 files: the exe itself and 35 from the Windows folder. The exe imports no C runtime file and keeps the flag that limits its imports to System32. The `measure` job fails if either changes.

## Text

Cyrillic and Latin are clean at every size on the page. At three times magnification software and skia-software look the same. Only 100 % scale was looked at.

## Why software

- It needs no graphics driver. Three of the six did not start on the runner, which has no graphics card, and a repair app is opened on PCs whose driver is missing or broken.
- It is the smallest of those that start, and the only one of them that builds with the C runtime linked in.

Against: every pixel is drawn by the processor. A large window at 150 % scale with animation or long scrolling will cost more than Direct3D, and that was not measured. The looks have no animation, and Slint lets us change the renderer without touching the pages.

Confidence: high for this kind of window, medium for 4K screens. Measure scrolling there before M6 closes.

## Open: the caret

Slint blinks the caret for as long as a field has the focus. That took 31 to 78 ms of processor time a minute in three runs (one minute each). All three looks open with the caret in the field, so the 0 ms budget does not hold in the first state people see. Either SPEC allows a blinking caret, or the caret stops after some seconds. Slint takes the blink rate from Windows and has no page setting to stop it (`cursor_flash_cycle` in i-slint-backend-winit 1.19.1), so the second needs code of ours.

## Repeat it

Once the workflow is on `main`:

```
gh workflow run window.yml -f what=measure
gh workflow run window.yml -f what=looks
```

Until then a push to `work/m4-window` with `[measure]` or `[looks]` in the last commit message starts the job. The numbers land in the job summary and in the artifact `measure`, the pictures in the artifact `looks`.

On your own PC, with nothing else in front (it opens windows):

```
cargo build --release -p mend-app --example spike --features window
mkdir out
cp target/release/examples/spike.exe out/spike-software.exe
powershell -File crates/app/measure.ps1 -Dir out -Out out
```

The other renderers are no longer in the tree. Commit 14cf39e builds software and both Skia ones, commit 561404b the two femtovg ones and vello.

## Looks

One content, three layouts, in `crates/app/ui/look1.slint` to `look3.slint`. Each has four states: just opened, facts arriving, network down, and what the change will do.

1. Page. One column, text and thin lines. The network sits in a strip at the bottom, and the repair is offered there. The change takes the whole page.
2. Desk. Facts and the way to the internet stay on the left. On the right are the question and a list of common troubles, and the repair takes the first row of that list. The change opens on the right, with the broken step still in sight.
3. Board. Facts as tiles, the way to the internet as a line with a visible break. The change slides over from the right.

Recommended: 2. The repair appears where the person is already reading, the list helps those who cannot describe the trouble, and the left side shows why the repair is offered. Against: it has the most on screen, and at 720x520 it is tight. Look 1 is the calmest, but its offer is at the bottom, far from the question in a full-screen window. Confidence: medium, no look was tried on a person yet.

`crates/app/tests/looks.rs` draws the pictures and checks that nothing moves when a fact arrives, that Tab reaches every button and each has a name, that text is 12 px or more and has 4.5:1 contrast.
