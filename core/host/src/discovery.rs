//! Finding GameStream hosts in the local network by their mDNS service.
use crate::Address;
use anyhow::{Result, bail};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

const SERVICE: &str = "_nvstream._tcp.local.";

/// Collect resolved addresses from the advertised GameStream service.
pub fn discover(timeout: Duration) -> Result<Vec<(String, Address)>> {
    let daemon = ServiceDaemon::new()?;
    let events = daemon.browse(SERVICE)?;
    let start = Instant::now();
    let mut results = BTreeSet::new();
    while let Some(remaining) = timeout.checked_sub(start.elapsed()) {
        match events.recv_timeout(remaining) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let name = info
                    .get_fullname()
                    .strip_suffix("._nvstream._tcp.local.")
                    .unwrap_or(info.get_hostname());
                if (1029..=u16::MAX - 21).contains(&info.get_port()) {
                    for ip in info.get_addresses() {
                        results.insert((name.to_owned(), Address::discovered(ip, info.get_port())));
                    }
                }
            }
            Ok(ServiceEvent::ServiceRemoved(_, full)) => {
                if let Some(name) = full.strip_suffix("._nvstream._tcp.local.") {
                    results.retain(|(n, _)| n != name);
                }
            }
            Ok(_) => {}
            Err(_) if start.elapsed() >= timeout => break,
            Err(_) => bail!("mDNS discovery stopped unexpectedly"),
        }
    }
    daemon.shutdown()?;
    Ok(results.into_iter().collect())
}
