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
            (Bus::Nvme, Answer::Data(Health::Nvme(health))) => {
                health.spare_percent <= 100
                    && health
                        .celsius
                        .is_none_or(|celsius| (-40..=125).contains(&celsius))
            }
            (Bus::Sata, health) => matches!(
                health,
                Answer::Data(Health::Sata(_) | Health::Asleep) | Answer::Unsupported
            ),
            (Bus::Raid, health) => matches!(
                health,
                Answer::Data(_) | Answer::Unsupported | Answer::AccessDenied
            ),
            // A virtual drive may have no log. That a real log is never lost is checked beside the
            // probe, against the driver's own answer.
            (Bus::Nvme | Bus::Usb | Bus::Other, health) => *health == Answer::Unsupported,
        };
        assert!(honest, "{drive:?}");
    }
    let none = Limits { items: 0, ..LIMITS };
    assert_eq!(drives(none), Answer::Partial(vec![]));
}
