//! UPnP actions over HTTP.

use std::time::{Duration, Instant};

use roxmltree::Document;
use url::Url;

use crate::Error;
use crate::http::{Failure, Http, Request, Response};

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

/// The longest a request takes.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Send a request to the player at `url`.
fn send(
    http: &dyn Http,
    url: &Url,
    headers: &[(&str, &str)],
    body: Option<&str>,
    timeout: Duration,
) -> Result<Response, Error> {
    let request = Request {
        url,
        headers,
        body,
        timeout,
    };
    http.send(&request)
        .map_err(|Failure { reason, sent }| Error::Unreachable {
            host: url.host_str().unwrap_or_default().to_owned(),
            reason,
            sent,
        })
}

/// Fetch `url`, a document describing `what`.
pub(crate) fn get(http: &dyn Http, url: &Url, what: &'static str) -> Result<String, Error> {
    let answer = send(http, url, &[], None, TIMEOUT)?;
    if !is_success(answer.status) {
        return Err(Error::Refused {
            action: what,
            code: answer.status.into(),
        });
    }
    Ok(answer.body)
}

fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

/// Run `action` on `service` of the player at `player`, and return the value
/// of the `wanted` argument of its answer. Give up at `by`, if that comes
/// before `TIMEOUT`.
pub(crate) fn call(
    http: &dyn Http,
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
    let headers = [
        ("Content-Type", "text/xml; charset=\"utf-8\""),
        ("SOAPACTION", &format!("\"{urn}#{action}\"")),
    ];
    let Response { status, body } = send(http, &url, &headers, Some(&body), left.min(TIMEOUT))?;
    let refused = |code| Error::Refused { action, code };
    let doc = match Document::parse(&body) {
        Ok(doc) => doc,
        Err(_) if !is_success(status) => return Err(refused(status.into())),
        Err(e) => {
            return Err(Error::Malformed {
                what: action,
                reason: e.to_string(),
            });
        }
    };
    let part = |name: &str| {
        doc.root_element()
            .children()
            .find(|n| n.tag_name().name() == "Body")?
            .children()
            .find(|n| n.tag_name().name() == name)
    };
    if let Some(fault) = part("Fault") {
        let code = fault
            .descendants()
            .find(|n| n.tag_name().name() == "errorCode")
            .and_then(|n| n.text()?.trim().parse().ok());
        return Err(refused(code.unwrap_or_else(|| status.into())));
    }
    if !is_success(status) {
        return Err(refused(status.into()));
    }
    let malformed = |reason| Error::Malformed {
        what: action,
        reason,
    };
    let answer = part(&format!("{action}Response"))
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
