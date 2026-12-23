//! UPnP actions over HTTP.

use std::io::ErrorKind;
use std::time::{Duration, Instant};

use roxmltree::Document;
use ureq::Agent;
use url::Url;

use crate::Error;

/// A Sonos player's service, at the path every player serves it on.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Service {
    Topology,
    Transport,
    Volume,
}

impl Service {
    fn name(self) -> &'static str {
        match self {
            Self::Topology => "ZoneGroupTopology",
            Self::Transport => "AVTransport",
            Self::Volume => "RenderingControl",
        }
    }

    fn path(self) -> String {
        match self {
            Self::Topology => "/ZoneGroupTopology/Control".to_owned(),
            _ => format!("/MediaRenderer/{}/Control", self.name()),
        }
    }
}

/// The longest body read, in bytes.
const MAX_BODY: u64 = 1 << 20;

/// The longest a request takes.
const TIMEOUT: Duration = Duration::from_secs(5);

/// The longest a connection takes. Shorter, to tell a request that was never
/// sent.
const CONNECT: Duration = Duration::from_secs(4);

/// Players close idle connections without notice, so none is reused.
pub(crate) fn agent() -> Agent {
    Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .timeout_connect(Some(CONNECT))
        .http_status_as_error(false)
        .max_idle_connections(0)
        .max_redirects(0)
        // Connect directly to the players.
        .proxy(None)
        .build()
        .new_agent()
}

fn unreachable(url: &Url, e: &ureq::Error) -> Error {
    let unsent = match e {
        ureq::Error::Io(e) => matches!(
            e.kind(),
            ErrorKind::ConnectionRefused
                | ErrorKind::HostUnreachable
                | ErrorKind::NetworkUnreachable
        ),
        ureq::Error::Timeout(ureq::Timeout::Resolve | ureq::Timeout::Connect)
        | ureq::Error::HostNotFound
        | ureq::Error::ConnectionFailed => true,
        _ => false,
    };
    Error::Unreachable {
        host: url.host_str().unwrap_or_default().to_owned(),
        reason: e.to_string(),
        sent: !unsent,
    }
}

/// Fetch `url`, a document describing `what`.
pub(crate) fn get(agent: &Agent, url: &Url, what: &'static str) -> Result<String, Error> {
    let mut answer = agent
        .get(url.as_str())
        .call()
        .map_err(|e| unreachable(url, &e))?;
    if !answer.status().is_success() {
        return Err(Error::Refused {
            action: what,
            code: answer.status().as_u16().into(),
        });
    }
    answer
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_string()
        .map_err(|e| unreachable(url, &e))
}

/// Run `action` on `service` of the player at `player`, and return the value
/// of the `wanted` argument of its answer. Give up at `by`, if that comes
/// before `TIMEOUT`.
pub(crate) fn call(
    agent: &Agent,
    by: Option<Instant>,
    player: &Url,
    service: Service,
    action: &'static str,
    args: &[(&str, &str)],
    wanted: Option<&str>,
) -> Result<String, Error> {
    let urn = format!("urn:schemas-upnp-org:service:{}:1", service.name());
    let mut url = player.clone();
    url.set_path(&service.path());
    url.set_query(None);
    let left = by.map_or(TIMEOUT, |by| by.saturating_duration_since(Instant::now()));
    if left.is_zero() {
        return Err(Error::Unreachable {
            host: url.host_str().unwrap_or_default().to_owned(),
            reason: "out of time".to_owned(),
            sent: false,
        });
    }
    let args: String = args
        .iter()
        .map(|(name, value)| format!("<{name}>{}</{name}>", escape(value)))
        .collect();
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
         <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>\
         <u:{action} xmlns:u=\"{urn}\">{args}</u:{action}></s:Body></s:Envelope>"
    );
    let mut answer = agent
        .post(url.as_str())
        .config()
        .timeout_global(Some(left.min(TIMEOUT)))
        .build()
        .header("Content-Type", "text/xml; charset=\"utf-8\"")
        .header("SOAPACTION", format!("\"{urn}#{action}\""))
        .send(body)
        .map_err(|e| unreachable(&url, &e))?;
    let status = answer.status();
    let text = answer
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_string()
        .map_err(|e| unreachable(&url, &e))?;
    let refused = |code| Error::Refused { action, code };
    let doc = match Document::parse(&text) {
        Ok(doc) => doc,
        Err(_) if !status.is_success() => return Err(refused(status.as_u16().into())),
        Err(e) => {
            return Err(Error::Malformed {
                what: action,
                reason: e.to_string(),
            });
        }
    };
    let body = |name: &str| {
        doc.root_element()
            .children()
            .find(|n| n.tag_name().name() == "Body")?
            .children()
            .find(|n| n.tag_name().name() == name)
    };
    if let Some(fault) = body("Fault") {
        let code = fault
            .descendants()
            .find(|n| n.tag_name().name() == "errorCode")
            .and_then(|n| n.text()?.trim().parse().ok());
        return Err(refused(code.unwrap_or_else(|| status.as_u16().into())));
    }
    if !status.is_success() {
        return Err(refused(status.as_u16().into()));
    }
    let malformed = |reason| Error::Malformed {
        what: action,
        reason,
    };
    let answer = body(&format!("{action}Response"))
        .ok_or_else(|| malformed(format!("no {action}Response")))?;
    let Some(wanted) = wanted else {
        return Ok(String::new());
    };
    answer
        .children()
        .find(|n| n.tag_name().name() == wanted)
        .map(|n| n.text().unwrap_or_default().to_owned())
        .ok_or_else(|| malformed(format!("no {wanted}")))
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_nobody_took_was_not_sent() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", closed.local_addr().unwrap());
        drop(closed);
        let answer = get(&agent(), &Url::parse(&url).unwrap(), "nothing");
        assert!(matches!(
            answer,
            Err(Error::Unreachable { sent: false, .. })
        ));
    }
}
