//! Which file of the model a PC gets. DECISIONS D12 has the numbers behind it.

const GIB: u64 = 1 << 30;
/// Windows keeps a part of the RAM for itself, so a PC sold with 12 GB shows less.
const LARGE_FROM: u64 = 11 * GIB;
/// Left free on the drive when the file is there. A full system drive is a fault of its own.
const SPARE_DISK: u64 = 2 * GIB;

/// One file at a fixed address. Whatever comes from there is compared with the length and the sum.
#[derive(Debug, PartialEq, Eq)]
pub struct Model {
    /// Name of the file here. Another model gets another name, so an old one is never taken for it.
    pub file: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    /// SHA-256, small letters.
    pub sha256: &'static str,
    /// Free RAM without which the engine is not started.
    pub needs_bytes: u64,
}

pub static SMALL: Model = Model {
    file: "Qwen3.5-4B-Q3_K_M.gguf",
    url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/e87f176479d0855a907a41277aca2f8ee7a09523/Qwen3.5-4B-Q3_K_M.gguf",
    bytes: 2_293_388_448,
    sha256: "d6981ab4d77ba712b48ef69d69042d75b5e39b9dce5fb5a5b054fd08e06afb95",
    needs_bytes: 7 * GIB / 2,
};

pub static LARGE: Model = Model {
    file: "Qwen3.5-4B-Q4_K_M.gguf",
    url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/e87f176479d0855a907a41277aca2f8ee7a09523/Qwen3.5-4B-Q4_K_M.gguf",
    bytes: 2_740_937_888,
    sha256: "00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4",
    needs_bytes: 4 * GIB,
};

/// The one for a PC with so much RAM in all.
pub fn for_ram(total_bytes: u64) -> &'static Model {
    if total_bytes < LARGE_FROM {
        &SMALL
    } else {
        &LARGE
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lack {
    /// So many bytes are missing.
    Memory(u64),
    Disk(u64),
}

impl Model {
    /// What keeps this PC from downloading and starting it now. `here` is how much of the file is there already.
    pub fn lack(&self, free_ram: u64, free_disk: u64, here: u64) -> Option<Lack> {
        let disk = self.bytes.saturating_sub(here) + SPARE_DISK;
        if free_ram < self.needs_bytes {
            Some(Lack::Memory(self.needs_bytes - free_ram))
        } else if here < self.bytes && free_disk < disk {
            Some(Lack::Disk(disk - free_disk))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pc_gets_the_file_of_its_size() {
        assert_eq!(for_ram(8 * GIB), &SMALL);
        assert_eq!(for_ram(12 * GIB - (GIB / 2)), &LARGE);
        assert_eq!(for_ram(16 * GIB), &LARGE);
    }

    #[test]
    fn what_is_missing_is_named() {
        let disk = SMALL.bytes + SPARE_DISK;
        assert_eq!(SMALL.lack(SMALL.needs_bytes, disk, 0), None);
        assert_eq!(
            SMALL.lack(SMALL.needs_bytes - 1, disk, 0),
            Some(Lack::Memory(1))
        );
        assert_eq!(
            SMALL.lack(SMALL.needs_bytes, disk - 5, 0),
            Some(Lack::Disk(5))
        );
        // The rest of a download that was cut, and a file that is whole.
        assert_eq!(SMALL.lack(SMALL.needs_bytes, disk - 5, 5), None);
        assert_eq!(SMALL.lack(SMALL.needs_bytes, 0, SMALL.bytes), None);
    }

    #[test]
    fn an_address_is_pinned_and_a_sum_is_a_sum() {
        for model in [&SMALL, &LARGE] {
            let (_, rest) = model.url.split_once("/resolve/").unwrap();
            let (revision, file) = rest.split_once('/').unwrap();
            assert!(model.url.starts_with("https://"));
            assert_eq!((revision.len(), file), (40, model.file));
            assert_eq!(model.sha256.len(), 64);
            assert!(
                model
                    .sha256
                    .bytes()
                    .all(|b| b"0123456789abcdef".contains(&b))
            );
        }
    }
}
