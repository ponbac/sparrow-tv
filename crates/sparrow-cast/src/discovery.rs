//! Finds Cast receivers with multicast DNS.

use std::{
    io,
    net::{IpAddr, SocketAddr},
};

use mdns_sd::{Receiver, ResolvedService, ServiceDaemon, ServiceEvent};
use sparrow_installed_playback::tv::CastDevice;

const SERVICE: &str = "_googlecast._tcp.local.";
/// The capability bit for a receiver with a screen.
const VIDEO_OUT: u32 = 1;

pub struct Finder {
    daemon: ServiceDaemon,
    events: Receiver<ServiceEvent>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Found {
    pub device: CastDevice,
    pub address: SocketAddr,
    /// What a later goodbye names it by.
    pub service: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Sighting {
    Found(Found),
    Gone(String),
}

impl Finder {
    pub fn new() -> io::Result<Self> {
        let daemon = ServiceDaemon::new().map_err(io::Error::other)?;
        let events = daemon.browse(SERVICE).map_err(io::Error::other)?;
        Ok(Self { daemon, events })
    }

    /// Returns nothing once the search has broken down.
    pub async fn next(&self) -> Option<Sighting> {
        loop {
            match self.events.recv_async().await.ok()? {
                ServiceEvent::ServiceResolved(service) => {
                    if let Some(found) = describe(&service) {
                        return Some(Sighting::Found(found));
                    }
                }
                ServiceEvent::ServiceRemoved(_, service) => return Some(Sighting::Gone(service)),
                _ => {}
            }
        }
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        self.daemon.shutdown().ok();
    }
}

fn describe(service: &ResolvedService) -> Option<Found> {
    let text = |key| {
        service
            .get_property_val_str(key)
            .filter(|value| !value.is_empty())
    };
    let capabilities: u32 = text("ca").and_then(|value| value.parse().ok()).unwrap_or(0);
    // Speakers and speaker groups can't show a Channel.
    if capabilities & VIDEO_OUT == 0 {
        return None;
    }
    let address = service.get_addresses_v4().into_iter().min()?;
    Some(Found {
        device: CastDevice {
            // An address can belong to several receivers, and change.
            id: text("id")?.into(),
            name: text("fn").or(text("md")).unwrap_or("TV").into(),
        },
        address: SocketAddr::new(IpAddr::V4(address), service.get_port()),
        service: service.get_fullname().into(),
    })
}

#[cfg(test)]
mod tests {
    use mdns_sd::ServiceInfo;

    use super::*;

    fn announced(capabilities: &str) -> Option<Found> {
        let service = ServiceInfo::new(
            SERVICE,
            "SHIELD-0a1b",
            "0a1b.local.",
            "192.0.2.7",
            8009,
            &[
                ("id", "0a1b"),
                ("fn", "Vardagsrummet på övervåningen"),
                ("md", "SHIELD Android TV"),
                ("ca", capabilities),
            ][..],
        )
        .unwrap()
        .as_resolved_service();
        describe(&service)
    }

    #[test]
    fn a_tv_is_named_by_its_owner_and_a_speaker_is_left_out() {
        let tv = announced("266245").unwrap();
        assert_eq!(&*tv.device.name, "Vardagsrummet på övervåningen");
        assert_eq!(tv.address, "192.0.2.7:8009".parse().unwrap());

        assert_eq!(announced("199428"), None);
    }
}
