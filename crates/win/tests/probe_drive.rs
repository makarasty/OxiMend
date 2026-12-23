#![cfg(windows)]

use std::time::Duration;

use mend_core::probe::{
    Answer, Limits,
    drive::{Bus, Health},
};
use mend_win::probe::drive::drives;

const LIMITS: Limits = Limits {
    time: Duration::from_secs(20),
    items: 64,
};

#[test]
fn every_drive_has_a_model_and_an_honest_health_answer() {
    let answer = drives(LIMITS);
    for drive in answer.data().expect("drives") {
        let model = drive.model.data().expect("model");
        assert_ne!(model.name, "");
        let honest = match (model.bus, &drive.health) {
            (Bus::Usb | Bus::Other, health) => *health == Answer::Unsupported,
            (Bus::Sata, health) => {
                matches!(health, Answer::Data(Health::Sata(_)) | Answer::Unsupported)
            }
            // A virtual drive may call itself NVMe and know no health log.
            (Bus::Nvme | Bus::Raid, health) => *health != Answer::Empty,
        };
        assert!(honest, "{drive:?}");
    }
    let none = Limits { items: 0, ..LIMITS };
    assert_eq!(drives(none), Answer::Partial(vec![]));
}
