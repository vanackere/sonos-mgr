use std::collections::HashSet;
use std::io::ErrorKind;
use std::net::{IpAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use url::Url;

use crate::{Error, Household, Http};

const SEARCH: &str = "M-SEARCH * HTTP/1.1\r\n\
    HOST: 239.255.255.250:1900\r\n\
    MAN: \"ssdp:discover\"\r\n\
    MX: 1\r\n\
    ST: urn:schemas-upnp-org:device:ZonePlayer:1\r\n\r\n";

/// Search the network for `wait` and return the households found, one for
/// each Sonos system. Reading their groups takes a little longer.
///
/// The search is a multicast sent through the default interface. Routers do
/// not forward it, so use [`Household::at`] for players on another network.
#[cfg(feature = "ureq")]
pub fn discover(wait: Duration) -> Result<Vec<Household>, Error> {
    discover_with(wait, crate::http::default_client())
}

/// Like `discover`, through another HTTP client.
pub fn discover_with(wait: Duration, http: Arc<dyn Http>) -> Result<Vec<Household>, Error> {
    let failed = |e: std::io::Error| Error::Search(e.to_string());
    let socket = UdpSocket::bind("0.0.0.0:0").map_err(failed)?;
    let started = Instant::now();
    // UDP loses packets, and a player asked twice answers twice.
    for _ in 0..2 {
        socket
            .send_to(SEARCH.as_bytes(), "239.255.255.250:1900")
            .map_err(failed)?;
    }
    let mut found: Vec<Url> = Vec::new();
    let mut buffer = [0; 2048];
    while let Some(left) = wait.checked_sub(started.elapsed()).filter(|d| !d.is_zero()) {
        socket.set_read_timeout(Some(left)).map_err(failed)?;
        let (n, from) = match socket.recv_from(&mut buffer) {
            Ok(received) => received,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            // Which of the two a timeout gives depends on the platform.
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
            Err(e) => return Err(failed(e)),
        };
        let answer = String::from_utf8_lossy(&buffer[..n]);
        if let Some(location) = location(&answer, from.ip())
            && !found.contains(&location)
        {
            found.push(location);
        }
    }
    // Each player reports its whole household. Skip the players of those
    // already found.
    let mut addresses: HashSet<Url> = HashSet::new();
    let mut players: HashSet<String> = HashSet::new();
    let mut households = Vec::new();
    for location in found {
        if addresses.contains(&location) {
            continue;
        }
        let household = match Household::at_with(location.as_str(), Arc::clone(&http)) {
            Ok(household) => household,
            Err(e) => {
                log::info!("no household from {location}: {e}");
                continue;
            }
        };
        let mut new = true;
        for group in household.groups() {
            for player in group.players {
                new &= players.insert(player);
            }
            addresses.insert(group.location);
            addresses.extend(group.rooms.into_iter().map(|r| r.location));
        }
        if new {
            households.push(household);
        }
    }
    Ok(households)
}

/// The description a search answer points to, if it is on the host that sent
/// the answer.
fn location(answer: &str, from: IpAddr) -> Option<Url> {
    let value = answer.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("location")
            .then_some(value.trim())
    })?;
    Url::parse(value)
        .ok()
        .filter(|u| u.scheme() == "http" && u.host_str() == Some(from.to_string().as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_speaks_for_its_sender_alone() {
        let answer =
            "HTTP/1.1 200 OK\r\nLocation: http://192.0.2.7:1400/xml/device_description.xml\r\n\r\n";
        let from = |ip: &str| location(answer, ip.parse().unwrap());
        assert_eq!(from("192.0.2.7").unwrap().port(), Some(1400));
        assert_eq!(from("192.0.2.8"), None);
    }
}
