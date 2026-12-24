# M2. Executors

Build the second half of milestone M2 of OxiMend: the code that changes Windows, puts it back, and connects the rules to the worker.

Read `docs/briefs/README.md` first. Branch: `work/m2-executors`, cut from `work/m1-rules` with the worker boundary merged in. If M1 moves on `main`, merge `main` into your branch.

Your folders: `crates/win/src/worker`, a new `crates/win/src/change`, `crates/worker`, and tests `crates/win/tests/change_*.rs` and `worker_*.rs`. Do not edit `crates/core`: if a type there does not fit Windows, put the case in the report.

Build only what the catalogue has today: user proxy, hosts lines, DNS of an adapter, DNS cache, adapter restart, WinHTTP proxy, Winsock reset. No executor without a catalogue entry.

Order, each its own commit:
1. `Store` over the protected journal file, and `Machine` for the system entries: read, compare and replace right before the write, instance tokens, boot identity. For each entry use the documented Windows call, not a command line, where one exists; cite it in the commit message. A hosts edit keeps the file's encoding, line endings, permissions and every line it does not own.
2. The user's own settings, run by the app without the worker, with their journal in the user's folder.
3. The worker speaks the contract of `mend-core`: its messages replace the temporary hello and ping, a cancel names its request, `recover` runs right after the journal opens, and consent stays a type no executor works without.
4. Questions M1 left open, answered by a test on the runner: does an empty `NameServer` return DNS to automatic; is a registry write plus a refresh enough for the user proxy, or is `InternetSetOption` needed; what a Winsock reset changes and whether it needs a restart.

Tests change the runner, so they need `OXIMEND_DISPOSABLE=1`, save what they touch and put it back, and never cut the runner off from GitHub: DNS and adapter tests use an adapter made for the test (a loopback or a virtual switch), not the one that carries the job.

Done when: for every entry labelled as undoable, apply plus undo restores the exact bytes or structure; killing the worker after each journal record leaves a state that recovery explains; a value changed by somebody else is never overwritten; the shipped worker does one full round (offer, plan, consent, apply, check, undo) through the pipe in a test; CI on your last commit is green; the report names each line with its test.
