# Working rules

1. Read SPEC before changing behaviour, the ARCHITECTURE section you touch, and your ROADMAP milestone. SPEC belongs to the owner. If a rule looks wrong, write down the case for and against with evidence and ask; do not work around it.
2. Changing a decision means updating its entry in DECISIONS: what changed, for, against, confidence, source. No evidence, no change.
3. Everything in the repository is in English, written the way a colleague would explain it: short, concrete, no sales talk, no filler. Russian appears only in interface translations, routing data and test fixtures.
4. No personal data, ever: no names, home paths, addresses, serial numbers, real logs, dumps or screenshots from anyone's PC. Fixtures are made up. `scripts/check-text.sh` catches the obvious cases; you are responsible for the rest.
5. Decisions go in `crates/core` with tests. `crates/win` wraps Windows. `unsafe` lives only there, in small functions with a `// SAFETY:` comment that states the invariant.
6. No `unwrap`, `expect`, `panic!` or `todo!` outside tests. A check that is not written yet returns an error. It never pretends to pass.
7. The worker takes catalogue ids, permitted values and tokens it handed out itself. Never add a request that carries a path, a command, a registry key or free text.
8. Comments give a reason the code cannot show. A changed line takes its comment with it.
9. Pick libraries by measurement: speed, size, memory, maintenance, unsafe code, licence. Popularity is no argument either way. Few lines of our own beat a new dependency. Versions go in the root `Cargo.toml`.
10. A performance claim comes with the command, the machine and the numbers.

## Checks

```sh
cargo fmt --all --check
bash scripts/check-text.sh
cargo clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings   # works on Linux
cargo test --locked -p mend-core
```

Windows tests run in CI. The repository is public, so the runners are free, but a run still takes minutes: make the Linux checks pass before pushing, and push finished steps, not every edit. Anyone can read what you push and every log, artifact and picture of a run.

Work on a branch, one logical change per commit, Conventional Commit messages (`feat(core): ...`). `main` takes only what `ci-ok` passed after the branch was brought up to date with `main`; two green branches can still break each other. Never set `RUSTFLAGS`: it replaces the flags in `.cargo/config.toml`. GitHub Actions are pinned to a full commit SHA. Tests clean up after themselves, and tests that write to Windows run only with `CI` and `OXIMEND_DISPOSABLE=1`.
