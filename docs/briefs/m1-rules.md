# M1. Rules

Build milestone M1 of OxiMend, the rules crate.

Read `docs/briefs/README.md` first. Branch: `cloud/m1-rules`.

Your folder: `crates/core`, except `crates/core/src/probe` (another session owns it; its `Answer` and `LogEvent` types are yours to use, not to change).

Order, each with its tests, each its own commit:
1. Contract types: `EntryId`, `Scope`, `Target`, `Value` (absent and empty are distinct), `CancelType`, `Plan` with instance tokens, `Request` and `Reply` with the hello (protocol number, interface language), and the journal record. JSON snapshots for all. Push this first: the worker session builds on it next.
2. The catalogue and its policy check, with the entries M4 needs: user proxy, hosts lines, DNS of an adapter, DNS cache, adapter restart, WinHTTP proxy, Winsock reset. Mark which can be undone. Look up each exact key, value type and default in Microsoft documentation and cite it in the commit message.
3. The journal: records, recovery, undo, as a pure state machine over an abstract store. Property tests for every interruption point.
4. The guard for repeated tool calls.
5. Log folding over `LogEvent`.
6. The sanitiser. Cover both slash directions, UNC paths, `DOMAIN\\user`, computer names given by the caller, IPv4 ranges, IPv6, MAC addresses, Wi-Fi names given by the caller, emails, keys. Russian fixtures go under a `fixtures/` folder, all invented.
7. The hardware verdict rule from SPEC "Hardware verdict", including "not enough evidence".

Done when: every "Done when" line of M1 in the roadmap holds, CI on your last commit is green, and the report names each line with the test that proves it.
