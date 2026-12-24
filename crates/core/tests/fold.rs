use mend_core::{fold::fold, probe::LogEvent};

fn event(provider: &str, id: u16, level: u8, unix_ms: i64, message: impl Into<String>) -> LogEvent {
    LogEvent {
        provider: provider.into(),
        id,
        level,
        unix_ms,
        message: message.into(),
    }
}

#[test]
fn hundreds_of_repeated_lines_become_a_few_with_counts() {
    let mut events = Vec::new();
    for n in 0..400_i64 {
        events.push(event(
            "Application Error",
            1000,
            2,
            n,
            format!(
                "Faulting application name: game.exe, version: 1.2.0.7, time stamp: 0x{:x}. Faulting process id: 0x{:x}. Report Id: {:08x}-{:04x}-4abc-8def-{:012x}",
                0x65a0_0000 + n, n * 4, n * 7919, n, n * 104_729
            ),
        ));
        events.push(event(
            "disk",
            153,
            3,
            n,
            format!(
                "The IO operation at logical block address 0x{n:x} for Disk {} was retried.",
                n % 2
            ),
        ));
        events.push(event(
            "EventLog",
            6008,
            2,
            n,
            format!(
                "The previous system shutdown at {:02}:{:02}:09 on \u{200e}{:02}.\u{200e}12.\u{200e}2026 was unexpected.",
                n % 24, n % 60, n % 28 + 1
            ),
        ));
    }
    let folded = fold(&events);
    let seen: Vec<_> = folded
        .iter()
        .map(|g| {
            (
                g.last.provider.as_str(),
                g.count,
                g.first_ms,
                g.last.unix_ms,
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("Application Error", 400, 0, 399),
            ("EventLog", 400, 0, 399),
            ("disk", 200, 1, 399),
            ("disk", 200, 0, 398),
        ]
    );
    assert_eq!(folded[2].last.message, events[399 * 3 + 1].message);
}

#[test]
fn different_news_stays_apart() {
    let same = "The device, \\Device\\Harddisk0\\DR0, has a bad block.";
    let events = [
        event("disk", 7, 2, 5, same),
        event("disk", 7, 2, 4, same.replace("disk0", "disk1")),
        event("disk", 7, 3, 9, same),
        event("disk", 8, 2, 3, same),
        event("other", 7, 2, 2, same),
        event("disk", 7, 2, 1, "Error on 10.0.22621.1"),
        event("disk", 7, 2, 0, "Error on 10.0.22631.1"),
    ];
    // The two builds are long numbers, so they do fold.
    let folded = fold(&events);
    assert_eq!(folded.len(), 6);
    assert_eq!(folded.iter().map(|g| g.count).sum::<u32>(), 7);
}

#[test]
fn error_codes_stay_apart() {
    for (one, other) in [
        ("0xc0000005", "0xc0000409"),
        ("0x80070005", "0x80070002"),
        ("0x0000009f", "0x00000133"),
        ("0x1000007e", "0x100000d1"),
        ("0x887A0005", "0x887A0006"),
        ("0xe06d7363", "0xe0434352"),
        ("c0000005", "c0000409"),
        ("80070005", "80070002"),
        ("%%1053", "%%1069"),
    ] {
        let events = [one, other].map(|code| event("a", 1, 2, 0, format!("Code: {code}.")));
        assert_eq!(fold(&events).len(), 2, "{one}");
    }
    let addresses = ["0x00007ff812345678", "0x1a2b", "0x65a01234"];
    assert_eq!(fold(&addresses.map(|a| event("a", 1, 2, 0, a))).len(), 1);
    let blocks = ["0x887a0005", "0xe06d7363"];
    let blocks = blocks.map(|b| event("a", 1, 2, 0, format!("block address {b} for Disk 1")));
    assert_eq!(fold(&blocks).len(), 1);
    // An id may start like a code.
    let ids = ["c0000005", "80070005", "12345678"];
    let ids = ids.map(|id| {
        event(
            "a",
            1,
            2,
            0,
            format!("{{{id}-1234-4abc-8def-0123456789ab}}"),
        )
    });
    assert_eq!(fold(&ids).len(), 1);
}

#[test]
fn the_worst_comes_first_and_order_of_input_does_not_matter() {
    let mut events = vec![
        event("a", 1, 0, 50, "no level"),
        event("a", 2, 3, 40, "warning"),
        event("a", 3, 1, 10, "critical, pid 4711"),
        event("a", 3, 1, 20, "critical, pid 4712"),
        event("a", 4, 2, 30, "error"),
    ];
    let folded = fold(&events);
    let ids: Vec<u16> = folded.iter().map(|g| g.last.id).collect();
    assert_eq!(ids, [3, 4, 2, 1]);
    assert_eq!(folded[0].last.message, "critical, pid 4712");
    events.reverse();
    assert_eq!(fold(&events), folded);
    assert_eq!(fold(&[]), []);
}
