# Briefs

One file per work stream. Everything here applies to each of them.

The bar: a finished product that a store reviewer accepts, with very little memory use, a fast start and no known bugs. Follow the plan. Before changing it, weigh the case for and against and say how sure you are. A faster or better library beats a popular one.

## Before you start

- Read `AGENTS.md`, `docs/SPEC.md`, `docs/ARCHITECTURE.md`, `docs/DECISIONS.md` and your milestone in `docs/ROADMAP.md`. They were checked against sources and reviewed twice.
- The earlier app at https://github.com/makarasty/OxiYapper (MIT or Apache, same owner) has working Windows code you may copy: pipe checks in `crates/oxi-platform/src/windows/pipe.rs`, DLL and process code, the style of its tests.

## Where things run

- You edit on the owner's own Windows PC, in a separate worktree and branch. The PC is in use, so keep it light: only `cargo fmt`, `cargo clippy` and `cargo test -p mend-core`, with `CARGO_BUILD_JOBS=4`.
- Everything else runs in GitHub Actions on every push of your branch, on a throwaway Windows machine that is an administrator whom UAC does not ask. Tests of `mend-win`, the worker and the app never run on the owner's PC, and neither do release builds.
- Read your own run and fix a red one.
- The repository is public (since 2026-12-24), so the standard runners are free. Waiting still costs time: push finished steps, and keep the Windows job under 10 minutes.
- Anyone can read a push, a log, an artifact and a picture of a run. Only made-up data goes there.

## Working

- Work can stop at any moment and be picked up later by someone who sees only your branch. Commit each finished piece and push it. Name the next step in the last commit message.
- Never push or merge into `main`, and open no pull request; the branch is reviewed and merged elsewhere.
- Other streams work in the other folders at the same time. Stay in yours. `Cargo.toml` and `Cargo.lock` are shared: touch them only for a dependency you can justify by measurement, in its own commit. Need something from another folder? Put it in the report.
- A rule that turns out wrong or impossible: write down the evidence, for and against, and your confidence; build what does not depend on it. Do not quietly deviate.
- Stage files by name. No `git stash`, `reset --hard`, `clean -f` or `push --force`. No trailers in commit messages.
- Long runs get a time limit of about twice their normal time.

## Report

The verdict first. Then each "Done when" line with the test or run that proves it, or "not checked"; what is open; defects seen outside your task, unfixed; the branch and last commit.
