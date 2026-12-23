# Briefs for cloud sessions

One file per session. Everything here applies to each of them.

The bar: a finished product that a store reviewer accepts, with very little memory use, a fast start and no known bugs. Follow the plan. Before changing it, weigh the case for and against and say how sure you are. A faster or better library beats a popular one.

- Read `AGENTS.md`, `docs/SPEC.md`, `docs/ARCHITECTURE.md`, `docs/DECISIONS.md` and your milestone in `docs/ROADMAP.md` first. They were checked against sources and reviewed twice.
- The earlier app at https://github.com/makarasty/OxiYapper (MIT or Apache, same owner) has working Windows code you may copy: pipe checks in `crates/oxi-platform/src/windows/pipe.rs`, DLL and process code, the style of its tests.
- Branch: `git fetch origin main && git switch -c cloud/<slug> origin/main`. Commit each finished piece and push the branch, because an idle machine can be reclaimed. Never push or merge into `main` and open no pull request; the branch is reviewed and merged elsewhere.
- The cloud machine is Linux. The checks in `AGENTS.md` work there. Windows tests run in GitHub Actions on every push of your branch, on a throwaway Windows machine that is an administrator with UAC off. Read your own run and fix a red one. If `gh` cannot read runs, say so.
- The project has about 1,200 Windows minutes a month. Push finished steps, and keep the Windows job under 5 minutes.
- Other sessions work in the other folders at the same time. Stay in yours. `Cargo.toml` and `Cargo.lock` are shared: touch them only for a dependency you can justify by measurement, in its own commit. Need something from another folder? Put it in the report.
- A rule that turns out wrong or impossible: write down the evidence, for and against, and your confidence; build what does not depend on it. Do not quietly deviate.
- Every commit ends with a blank line and `Co-authored-by:` plus the author of the first commit on `main` (`git log --reverse --format='%an <%ae>' | head -1`). No other trailer.
- Nothing is called done without the check that proves it: the command and its result, or "not checked".
- A defect outside your task goes into the report, unfixed.
- No `git stash`, `reset --hard`, `clean -f` or `push --force`. Long runs get a time limit of about twice their normal time.

The last message is the report, in Russian, about 150 words, readable on a phone: the verdict and what is needed from the owner first; then what changed; what is open; what was checked and what was not; the branch and last commit. One plain question at the end if something waits on the owner.
