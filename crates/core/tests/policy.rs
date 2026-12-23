mod common;

use common::{Pc, adapter, broken_pc, dns, hosts, line};
use mend_core::{
    catalogue::{ENTRIES, Entry, Risk, TargetRule, find},
    contract::{
        Bytes, EntryId, Fault, Hive, Plan, Precondition, Reason, Refusal, Scope, Step, Target,
        Token, Value,
    },
    machine::Machine,
    policy::{Tokens, check},
};

fn step(entry: &str, token: Option<Token>, value: Value) -> Step {
    Step {
        entry: EntryId(entry.into()),
        token,
        value,
    }
}

fn targets_of(entry: &Entry) -> Vec<Target> {
    match entry.target {
        TargetRule::HostsLine => vec![hosts(0), hosts(1), hosts(2)],
        TargetRule::AdapterDns => vec![dns()],
        TargetRule::Adapter => vec![adapter()],
        _ => vec![],
    }
}

fn token(tokens: &mut Tokens, entry: &str, target: &Target) -> Option<Token> {
    let entry = find(entry)?;
    let offers = tokens.hand_out(entry, targets_of(entry));
    offers.iter().find(|(_, t)| t == target).map(|(t, _)| *t)
}

/// Checks a plan of one step on the side its entry belongs to.
fn one(step: Step, tokens: &Tokens, pc: &mut Pc) -> Result<Value, Reason> {
    let side = find(&step.entry.0).map_or(Scope::System, |entry| entry.scope);
    check(&Plan { steps: vec![step] }, side, tokens, pc)
        .map(|changes| changes[0].new_value().clone())
        .map_err(|refusal| refusal.reason)
}

#[test]
fn every_entry_accepts_its_own_value() {
    let mut pc = broken_pc();
    for entry in ENTRIES {
        let mut tokens = Tokens::new(1);
        let offers = tokens.hand_out(entry, targets_of(entry));
        // The last offer is one the entry can work on; the first hosts line is a comment.
        let (token, target) = match entry.target.fixed() {
            Some(target) => (None, target),
            None => (
                offers.last().map(|(t, _)| *t),
                offers.last().unwrap().1.clone(),
            ),
        };
        let present = pc.read(&target).unwrap();
        let value = entry.new_value(&present).unwrap();
        let plan = Plan {
            steps: vec![step(entry.id, token, value.clone())],
        };
        let changes = check(&plan, entry.scope, &tokens, &mut pc).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].entry(), entry);
        assert_eq!(changes[0].target(), &target);
        assert_eq!(changes[0].old(), &present);
        assert_eq!(changes[0].new_value(), &value);
    }
}

#[test]
fn an_unknown_entry_is_refused() {
    let result = one(
        step("registry_write", None, Value::dword(0)),
        &Tokens::new(1),
        &mut broken_pc(),
    );
    assert_eq!(result, Err(Reason::UnknownEntry));
}

/// Every entry against every kind of value: only the one the entry computes itself gets through.
#[test]
fn a_value_outside_the_permitted_set_is_refused() {
    let mut pc = broken_pc();
    let mut values = vec![
        Value::Absent,
        Value::dword(0),
        Value::dword(1),
        line("# 0.0.0.0 example.com"),
        line("# \t0.0.0.0 example.org # why"),
        line("192.0.2.9 bank.example"),
        line(""),
        Value::Servers("192.0.2.9".into()),
        Value::Servers(String::new()),
        Value::Proxy {
            server: "192.0.2.9:1".into(),
            bypass: None,
        },
        Value::AdapterDown,
        Value::Unknown,
        Value::Done,
    ];
    values.extend(pc.cells.iter().map(|(_, value)| value.clone()));
    let (mut passed, mut refused) = (0, 0);
    for entry in ENTRIES {
        let mut tokens = Tokens::new(1);
        let mut cases = tokens
            .hand_out(entry, targets_of(entry))
            .into_iter()
            .map(|(token, target)| (Some(token), target))
            .collect::<Vec<_>>();
        cases.extend(entry.target.fixed().map(|target| (None, target)));
        for (token, target) in cases {
            let allowed = entry.new_value(&pc.read(&target).unwrap());
            for value in &values {
                let result = one(step(entry.id, token, value.clone()), &tokens, &mut pc);
                if Ok(value) == allowed.as_ref() {
                    assert_eq!(result.as_ref(), Ok(value), "{}", entry.id);
                    passed += 1;
                } else {
                    let why = allowed.clone().err().unwrap_or(Reason::ValueNotPermitted);
                    assert_eq!(result, Err(why), "{}", entry.id);
                    refused += 1;
                }
            }
        }
    }
    assert!(passed >= ENTRIES.len() && refused > 100);
}

#[test]
fn a_stale_token_is_refused() {
    let mut pc = broken_pc();
    let mut tokens = Tokens::new(1);
    let old = token(&mut tokens, "adapter_restart", &adapter());
    let restart = |token| step("adapter_restart", token, Value::Done);
    assert_eq!(one(restart(old), &tokens, &mut pc), Ok(Value::Done));

    let new = token(&mut tokens, "adapter_restart", &adapter());
    assert_eq!(
        one(restart(old), &tokens, &mut pc),
        Err(Reason::StaleToken),
        "replaced by a newer list"
    );
    assert_eq!(one(restart(new), &tokens, &mut pc), Ok(Value::Done));

    let mut next_run = Tokens::new(2);
    token(&mut next_run, "adapter_restart", &adapter());
    token(&mut next_run, "adapter_restart", &adapter());
    assert_eq!(
        one(restart(new), &next_run, &mut pc),
        Err(Reason::StaleToken),
        "same number, another run of the worker"
    );
    assert_eq!(
        one(restart(None), &tokens, &mut pc),
        Err(Reason::StaleToken)
    );
}

#[test]
fn a_token_works_only_for_the_entry_it_was_made_for() {
    let mut pc = broken_pc();
    let mut tokens = Tokens::new(1);
    let for_dns = token(&mut tokens, "adapter_dns_automatic", &dns());
    token(&mut tokens, "adapter_restart", &adapter());
    assert_eq!(
        one(
            step("adapter_restart", for_dns, Value::Done),
            &tokens,
            &mut pc
        ),
        Err(Reason::StaleToken)
    );
    assert_eq!(
        one(
            step("dns_cache_flush", for_dns, Value::Done),
            &tokens,
            &mut pc
        ),
        Err(Reason::UnexpectedToken)
    );
}

#[test]
fn the_wrong_scope_is_refused() {
    let mut pc = broken_pc();
    let tokens = Tokens::new(1);
    for (entry, value, right, wrong) in [
        (
            "user_proxy_off",
            Value::dword(0),
            Scope::User,
            Scope::System,
        ),
        (
            "winhttp_proxy_off",
            Value::Absent,
            Scope::System,
            Scope::User,
        ),
    ] {
        let plan = Plan {
            steps: vec![step(entry, None, value)],
        };
        assert!(check(&plan, right, &tokens, &mut pc).is_ok());
        assert_eq!(
            check(&plan, wrong, &tokens, &mut pc),
            Err(Refusal {
                step: 0,
                reason: Reason::WrongScope
            })
        );
    }
}

#[test]
fn every_entry_says_whose_settings_it_changes() {
    for (target, _) in broken_pc().cells {
        for entry in ENTRIES.iter().filter(|entry| entry.target.fits(&target)) {
            assert_eq!(entry.scope, target.scope(), "{}", entry.id);
        }
    }
}

#[test]
fn one_bad_step_refuses_the_whole_plan() {
    let mut pc = broken_pc();
    let tokens = Tokens::new(1);
    let good = step("winhttp_proxy_off", None, Value::Absent);
    let refused = |steps: Vec<Step>, pc: &mut Pc| {
        check(&Plan { steps }, Scope::System, &tokens, pc).unwrap_err()
    };
    assert_eq!(
        refused(vec![good.clone(), step("x", None, Value::Done)], &mut pc),
        Refusal {
            step: 1,
            reason: Reason::UnknownEntry
        }
    );
    assert_eq!(
        refused(vec![good.clone(), good], &mut pc),
        Refusal {
            step: 1,
            reason: Reason::SameTargetTwice
        }
    );
    assert_eq!(refused(vec![], &mut pc).reason, Reason::EmptyPlan);
}

#[test]
fn the_state_of_the_pc_can_refuse_a_plan() {
    let tokens = Tokens::new(1);
    let off = step("user_proxy_off", None, Value::dword(0));

    let mut pc = broken_pc();
    pc.ready = false;
    assert_eq!(
        one(off.clone(), &tokens, &mut pc),
        Err(Reason::NotMet(Precondition::ProxyIsPerUser))
    );

    let mut pc = broken_pc();
    let target = find("user_proxy_off").unwrap().target.fixed().unwrap();
    pc.set(&target, &Value::dword(0)).unwrap();
    assert_eq!(one(off.clone(), &tokens, &mut pc), Err(Reason::AlreadySet));

    pc.cells.clear();
    assert_eq!(
        one(off, &tokens, &mut pc),
        Err(Reason::Unreadable(Fault::Gone))
    );
}

#[test]
fn an_adapter_somebody_switched_off_stays_off() {
    let mut pc = broken_pc();
    pc.set(&adapter(), &Value::AdapterDown).unwrap();
    let mut tokens = Tokens::new(1);
    let token = token(&mut tokens, "adapter_restart", &adapter());
    assert_eq!(
        one(
            step("adapter_restart", token, Value::Done),
            &tokens,
            &mut pc
        ),
        Err(Reason::ValueNotPermitted)
    );
}

#[test]
fn a_setting_that_is_already_off_is_no_change() {
    let tokens = Tokens::new(1);
    for (entry, value) in [
        ("user_proxy_off", Value::dword(0)),
        ("user_proxy_script_off", Value::Absent),
        ("winhttp_proxy_off", Value::Absent),
    ] {
        let target = find(entry).unwrap().target.fixed().unwrap();
        for present in [Value::Absent, value.clone()] {
            let mut pc = broken_pc();
            pc.set(&target, &present).unwrap();
            let result = one(step(entry, None, value.clone()), &tokens, &mut pc);
            assert_eq!(result, Err(Reason::AlreadySet), "{entry} {present:?}");
        }
    }
}

#[test]
fn settings_that_undo_could_not_restore_are_left_alone() {
    let mut pc = broken_pc();
    pc.set(&Target::WinHttpProxy, &Value::Extended).unwrap();
    pc.set(&dns(), &Value::Extended).unwrap();
    let mut tokens = Tokens::new(1);
    let token = token(&mut tokens, "adapter_dns_automatic", &dns());
    for step in [
        step("winhttp_proxy_off", None, Value::Absent),
        step("adapter_dns_automatic", token, Value::Absent),
    ] {
        assert_eq!(one(step, &tokens, &mut pc), Err(Reason::WouldLoseSettings));
    }
}

/// Written out by hand: the pretend PC takes its targets from the catalogue, so a wrong key there would
/// go unnoticed everywhere else.
#[test]
fn the_catalogue_is_exactly_this() {
    let internet = |name: &str| {
        Some(Target::RegistryValue {
            hive: Hive::CurrentUser,
            key: r"Software\Microsoft\Windows\CurrentVersion\Internet Settings".into(),
            name: name.into(),
        })
    };
    let off = Value::Registry {
        kind: 4,
        data: Bytes(vec![0, 0, 0, 0]),
    };
    let servers = Value::Servers("192.0.2.1".into());
    let proxy = Value::Proxy {
        server: "192.0.2.1:1".into(),
        bypass: None,
    };
    let text = Value::Registry {
        kind: 1,
        data: Bytes(vec![0x68, 0, 0, 0]),
    };
    let (user, system) = (Scope::User, Scope::System);
    // Entry, whose setting, risk, fixed target, a present value, what replaces it, undo, restart.
    #[rustfmt::skip]
    let table = [
        ("user_proxy_off", user, Risk::Low, internet("ProxyEnable"), Value::dword(1), off, true, false),
        ("user_proxy_script_off", user, Risk::Low, internet("AutoConfigURL"), text, Value::Absent, true, false),
        ("hosts_line_off", system, Risk::Low, None, line("192.0.2.1 a"), line("# 192.0.2.1 a"), true, false),
        ("adapter_dns_automatic", system, Risk::Low, None, servers, Value::Absent, true, false),
        ("dns_cache_flush", system, Risk::Low, Some(Target::DnsCache), Value::Unknown, Value::Done, false, false),
        ("adapter_restart", system, Risk::Medium, None, Value::AdapterUp, Value::Done, false, false),
        ("winhttp_proxy_off", system, Risk::Low, Some(Target::WinHttpProxy), proxy, Value::Absent, true, false),
        ("winsock_reset", system, Risk::High, Some(Target::WinsockCatalog), Value::Unknown, Value::Done, false, true),
    ];
    assert_eq!(ENTRIES.len(), table.len());
    for (entry, (id, scope, risk, target, present, new, undo, restart)) in ENTRIES.iter().zip(table)
    {
        assert_eq!((entry.id, entry.scope, entry.risk), (id, scope, risk));
        assert_eq!(entry.target.fixed(), target, "{id}");
        assert_eq!(entry.new_value(&present), Ok(new), "{id}");
        assert_eq!(
            (entry.can_be_undone(), entry.needs_restart),
            (undo, restart),
            "{id}"
        );
    }
}
