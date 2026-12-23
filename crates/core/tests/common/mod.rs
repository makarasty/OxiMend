//! A pretend PC and a small random source, shared by the tests.
#![allow(dead_code, reason = "each test binary uses its own part")]

use mend_core::{
    contract::{Bytes, Fault, IpFamily, Precondition, Target, Value},
    machine::Machine,
};

/// A target as the tests see it: what it holds now and whether its entry's preconditions are true.
pub struct Pc {
    pub cells: Vec<(Target, Value)>,
    pub ready: bool,
}

impl Machine for Pc {
    fn read(&mut self, target: &Target) -> Result<Value, Fault> {
        self.cells
            .iter()
            .find(|(t, _)| t == target)
            .map(|(_, value)| value.clone())
            .ok_or(Fault::Gone)
    }

    fn replace(&mut self, target: &Target, expected: &Value, value: &Value) -> Result<bool, Fault> {
        if self.read(target)? != *expected {
            return Ok(false);
        }
        self.set(target, value).map(|()| true)
    }

    fn holds(&mut self, _: Precondition, _: &Target) -> Result<bool, Fault> {
        Ok(self.ready)
    }
}

impl Pc {
    /// What anybody else on the PC can do.
    pub fn set(&mut self, target: &Target, value: &Value) -> Result<(), Fault> {
        let cell = self
            .cells
            .iter_mut()
            .find(|(t, _)| t == target)
            .ok_or(Fault::Gone)?;
        cell.1 = match (target, value) {
            (Target::Adapter { .. }, Value::Done) => Value::AdapterUp,
            (_, Value::Done) => Value::Unknown,
            _ => value.clone(),
        };
        Ok(())
    }
}

pub fn hosts(line: u32) -> Target {
    Target::HostsLine { line }
}

pub fn dns() -> Target {
    Target::AdapterDns {
        adapter: "{A}".into(),
        family: IpFamily::V4,
    }
}

pub fn adapter() -> Target {
    Target::Adapter {
        adapter: "{A}".into(),
    }
}

pub fn line(text: &str) -> Value {
    Value::Line(Bytes(text.as_bytes().to_vec()))
}

/// Something wrong with every setting the catalogue can repair.
pub fn broken_pc() -> Pc {
    let mut cells: Vec<(Target, Value)> = mend_core::catalogue::ENTRIES
        .iter()
        .filter_map(|entry| entry.target.fixed())
        .map(|target| {
            let value = match &target {
                Target::RegistryValue { name, .. } if name == "ProxyEnable" => Value::dword(1),
                Target::RegistryValue { .. } => Value::Registry {
                    kind: 1,
                    data: Bytes(b"h\0:\0\0\0".to_vec()),
                },
                Target::WinHttpProxy => Value::Proxy {
                    server: "127.0.0.1:8080".into(),
                    bypass: None,
                },
                _ => Value::Unknown,
            };
            (target, value)
        })
        .collect();
    cells.extend([
        (hosts(0), line("# sample")),
        (hosts(1), line("0.0.0.0 example.com")),
        (hosts(2), line("\t0.0.0.0 example.org # why")),
        (dns(), Value::Servers("192.0.2.1".into())),
        (adapter(), Value::AdapterUp),
    ]);
    Pc { cells, ready: true }
}

/// splitmix64: enough for picking test cases, and a failing seed can be run again.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, limit: usize) -> usize {
        usize::try_from(self.next() % limit as u64).unwrap_or(0)
    }

    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}
