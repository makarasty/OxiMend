# M4. First window: spike and looks

Find out what the first window of OxiMend costs, and draw three looks for the owner to choose from. Nothing here repairs a PC yet, and nothing you draw is final.

Read `docs/briefs/README.md` first. Branch: `work/m4-window`. Your folder: `crates/app`. The shared `Cargo.toml`, `Cargo.lock` and `deny.toml` may change for Slint only.

## Spike

One page in Slint with Russian and English text, a list and a button, built in release mode. Measure in GitHub Actions, for each renderer Slint offers without extra system libraries: exe size, private memory with the window open, time from process start to the first painted frame, processor time over an idle minute. Several runs each, median and spread, the runner named. Check that Cyrillic is drawn well, that the C runtime is still linked in, and what the window loads. Compare with the budgets in SPEC. Say which renderer to take, the case against it, and how sure you are.

## Looks

The first screen people see: they describe a problem in their own words, facts about the PC fill in, and when the network is down the app offers to repair it. Draw the same content in three looks that differ in layout and character, not only in colour. Show these states: just opened, facts still arriving, network down with a repair offered, and what the change will do with "Can be undone". Real Russian wording, invented facts.

- Written for a worried person who is no expert: calm, plain, one clear next step. No health score, no red alarm, no counts of problems, no decoration without a job.
- Nothing moves when a fact arrives. Text at least 12 px and 4.5:1 contrast, keyboard and screen reader names from the start, usable at 720x520 and full screen, light and dark.
- The house rules of the earlier app are a good base: `docs/UI-RULES.md` and `docs/DESIGN-SYSTEM.md` in https://github.com/makarasty/OxiYapper. It must look like a relative of that app, not a copy.

Render each look in CI to PNG (light and dark, 1280x860, plus one at 720x520) as a build artifact. Pictures do not go into the repository.

Done when: the numbers are in `docs/WINDOW.md` with the command that repeats them, twelve or more pictures are downloaded for review, CI on your last commit is green, and the report says which look you would choose and why.
