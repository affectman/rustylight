//! Wake-on-LAN: the magic packet, to every network the computer may be on.
use anyhow::{Result, ensure};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};

pub fn parse_mac(value: &str) -> Option<[u8; 6]> {
    let mut mac = [0; 6];
    let mut octets = value.split(':');
    for octet in &mut mac {
        let part = octets.next()?;
        if part.len() != 2 {
            return None;
        }
        *octet = u8::from_str_radix(part, 16).ok()?;
    }
    (octets.next().is_none() && mac != [0; 6] && mac[0] & 1 == 0).then_some(mac)
}

/// Every local IPv4 network as (address, netmask).
#[cfg(feature = "interfaces")]
fn local_networks() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .iter()
        .filter_map(|interface| match &interface.addr {
            if_addrs::IfAddr::V4(v4) if !v4.ip.is_loopback() => Some((v4.ip, v4.netmask)),
            _ => None,
        })
        .collect()
}

/// Without the interface list only the limited broadcast and the last address are tried.
#[cfg(not(feature = "interfaces"))]
fn local_networks() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    vec![]
}

pub fn wake(mac: [u8; 6]) -> Result<()> {
    wake_at(mac, None)
}

/// Send the magic packet everywhere a sleeping host can hear it: the limited broadcast, the
/// directed broadcast of every local IPv4 network (routers often drop 255.255.255.255 on
/// another segment) and the host's last address, on the usual ports 9 and 7.
pub fn wake_at(mac: [u8; 6], last: Option<IpAddr>) -> Result<()> {
    ensure!(mac != [0; 6] && mac[0] & 1 == 0, "Invalid host MAC address");
    let mut magic = [0xff; 102];
    for octets in magic[6..].chunks_exact_mut(mac.len()) {
        octets.copy_from_slice(&mac);
    }
    let targets = wake_targets(local_networks(), last);
    let v4 = UdpSocket::bind("0.0.0.0:0")?;
    v4.set_broadcast(true)?;
    let v6 = UdpSocket::bind("[::]:0").ok();
    let mut sent = 0;
    let mut failure = None;
    for target in targets {
        let socket = match target {
            SocketAddr::V4(_) => Some(&v4),
            SocketAddr::V6(_) => v6.as_ref(),
        };
        match socket.map(|socket| socket.send_to(&magic, target)) {
            Some(Ok(_)) => sent += 1,
            Some(Err(error)) => failure = Some(error),
            None => {}
        }
    }
    match failure {
        Some(error) if sent == 0 => Err(error.into()),
        _ => Ok(()),
    }
}

pub(crate) fn wake_targets(
    networks: impl IntoIterator<Item = (Ipv4Addr, Ipv4Addr)>,
    last: Option<IpAddr>,
) -> Vec<SocketAddr> {
    let mut addresses = vec![IpAddr::V4(Ipv4Addr::BROADCAST)];
    for (ip, mask) in networks {
        // A /31 or /32 network has no broadcast address.
        if u32::from(mask).leading_ones() <= 30 {
            addresses.push(IpAddr::V4(Ipv4Addr::from(u32::from(ip) | !u32::from(mask))));
        }
    }
    addresses.extend(last.filter(|ip| !ip.is_unspecified() && !ip.is_loopback()));
    let mut targets = Vec::new();
    for address in addresses {
        for port in [9, 7] {
            let target = SocketAddr::new(address, port);
            if !targets.contains(&target) {
                targets.push(target);
            }
        }
    }
    targets
}
