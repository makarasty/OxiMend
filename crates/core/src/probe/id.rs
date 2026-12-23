//! The names of all probes.

use serde::{Deserialize, Serialize};

/// Every probe there is. The list is closed: whoever asks for a probe, the model included, names one
/// of these and passes no path, query or address of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeId {
    WindowsBuild,
    Memory,
    Cores,
    Gpus,
    Disks,
    PowerPlan,
    Link,
    Addresses,
    Gateways,
    SystemDns,
    PublicDns,
    /// Through the user's proxy, if any.
    Https,
    /// Past every proxy setting.
    HttpsDirect,
    Proxy,
    DnsSettings,
    Tunnels,
    Hosts,
    Management,
    SystemLog,
    ApplicationLog,
    HardwareEvents,
    Drives,
    Throttle,
    Startup,
}

impl ProbeId {
    /// Whether the answer depends on who runs the probe. Such a probe runs in the app: the
    /// administrator who approved the worker may be another person with other settings.
    pub fn is_personal(self) -> bool {
        matches!(self, Self::Https | Self::Proxy | Self::Startup)
    }
}

#[cfg(test)]
mod tests {
    use super::ProbeId;

    #[test]
    fn a_name_outside_the_list_is_refused() {
        let read = |json| serde_json::from_str::<ProbeId>(json).ok();
        assert_eq!(read(r#""public_dns""#), Some(ProbeId::PublicDns));
        assert_eq!(read(r#""security_log""#), None);
        assert_eq!(
            serde_json::to_string(&ProbeId::HardwareEvents).unwrap(),
            r#""hardware_events""#
        );
    }

    #[test]
    fn what_belongs_to_the_user_stays_in_the_app() {
        assert!(ProbeId::Proxy.is_personal() && ProbeId::Startup.is_personal());
        assert!(ProbeId::Https.is_personal() && !ProbeId::HttpsDirect.is_personal());
        assert!(!ProbeId::Drives.is_personal());
    }
}
