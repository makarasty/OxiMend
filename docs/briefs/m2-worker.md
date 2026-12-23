# M2. Worker boundary

Build the first half of milestone M2 of OxiMend: the boundary between the app and its administrator worker. This is the security core of the product, so a test that cannot fail is worse than none: every "must be refused" test needs a twin that succeeds.

Read `docs/briefs/README.md` first. Branch: `cloud/m2-worker`.

Your folders: `crates/worker`, `crates/win/src/worker`, and tests named `crates/win/tests/worker_*.rs`. You may add `windows-sys` features in `crates/win/Cargo.toml`. Do not touch `crates/core`: messages are only hello and ping for now, defined on your side and generic enough that the real types drop in later.

Order:
1. The largest unknown first: approval by a different administrator account. On the runner, create a temporary second user without administrator rights, run a client as that user, and prove which of the checks in ARCHITECTURE "Pipe" work across accounts: the pipe's access list, the server PID against the launched process, the client PID, the client SID through an identification-level token. If one fails, find the working variant in Microsoft documentation and report it with evidence.
2. The pipe with cancellable, time-limited reads and writes, the 1 MiB line limit, and rejection of unknown messages. Plain threads; no async runtime (DECISIONS D18). Say so with evidence if that turns out wrong.
3. The protected `ProgramData` folder: creation with its access list, the owner check, moving an untrusted folder aside, the final-path check for files, the exclusive lock.
4. The confirmation dialog in the worker, consent as a library parameter, no skip switch.
5. Lifetime: idle exit, exit on a broken pipe, no process left behind when either side is killed.
6. Hardening from ARCHITECTURE "Hardening" for the worker, including an embedded manifest for both exes (`asInvoker`, long paths, UTF-8, per-monitor DPI for the app), without breaking the CI check of imports.

Executors for registry values, services and files wait for M1's types. Do not start them.

Done when: the first "Done when" of M2 holds, every rights test in ARCHITECTURE "Tests" passes on the Windows runner under the second user, CI on your last commit is green, and the report lists what only a real UAC prompt can prove.
