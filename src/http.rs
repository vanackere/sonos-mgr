use std::time::Duration;

use url::Url;

/// The HTTP client that requests go through.
///
/// The crate uses `ureq` by default. To use another client, implement this and
/// pass it to [`discover_with`](crate::discover_with) or
/// [`Household::at_with`](crate::Household::at_with). Turn default features
/// off to leave `ureq` out.
///
/// Requests go to players on the local network, so send them directly rather
/// than through a proxy. Players close idle connections without notice: open a
/// new one for each request. Never send a request twice. Players do not
/// redirect, so there is no need to follow.
pub trait Http: Send + Sync {
    /// Send `request` and wait for the whole answer. An error status is an
    /// answer too, and that of a `POST` needs its body, which tells why.
    fn send(&self, request: &Request<'_>) -> Result<Response, Failure>;
}

/// A request to a player: a `POST` if it has a body, a `GET` otherwise.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct Request<'a> {
    /// The address to send it to.
    pub url: &'a Url,
    /// The headers to add, by name.
    pub headers: &'a [(&'a str, &'a str)],
    /// The body to post.
    pub body: Option<&'a str>,
    /// The longest to wait, from connecting to the end of the answer.
    pub timeout: Duration,
}

/// A player's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// The HTTP status.
    pub status: u16,
    /// The body, which players send as UTF-8. Refuse one longer than a
    /// megabyte: anything on the network can answer.
    pub body: String,
}

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// What went wrong.
    pub reason: String,
    /// Whether the player may have received the request. `false` only if it
    /// was certainly not sent, as when the connection fails. In doubt, `true`:
    /// a volume that a player took without answering is then recognised.
    pub sent: bool,
}

#[cfg(feature = "ureq")]
pub(crate) fn default_client() -> std::sync::Arc<dyn Http> {
    std::sync::Arc::new(with_ureq::Client::new())
}

#[cfg(feature = "ureq")]
mod with_ureq {
    use std::io::ErrorKind;
    use std::time::Duration;

    use ureq::{Agent, Error, Timeout};

    use super::{Failure, Http, Request, Response};

    /// The longest body read, in bytes.
    const MAX_BODY: u64 = 1 << 20;

    /// The longest a connection takes. Shorter than most requests may take, to
    /// tell one that was never sent.
    const CONNECT: Duration = Duration::from_secs(4);

    pub(super) struct Client(Agent);

    impl Client {
        pub(super) fn new() -> Self {
            let config = Agent::config_builder()
                .timeout_connect(Some(CONNECT))
                .http_status_as_error(false)
                .max_idle_connections(0)
                .max_redirects(0)
                .proxy(None);
            Self(config.build().new_agent())
        }
    }

    impl Http for Client {
        fn send(&self, request: &Request<'_>) -> Result<Response, Failure> {
            let url = request.url.as_str();
            let timeout = Some(request.timeout);
            let answer = if let Some(body) = request.body {
                let mut post = self.0.post(url);
                for (name, value) in request.headers {
                    post = post.header(*name, *value);
                }
                post.config().timeout_global(timeout).build().send(body)
            } else {
                let mut get = self.0.get(url);
                for (name, value) in request.headers {
                    get = get.header(*name, *value);
                }
                get.config().timeout_global(timeout).build().call()
            };
            let mut answer = answer.map_err(|e| failure(&e))?;
            let status = answer.status();
            // Only a SOAP fault says more than its status.
            if request.body.is_none() && !status.is_success() {
                return Ok(Response {
                    status: status.as_u16(),
                    body: String::new(),
                });
            }
            Ok(Response {
                status: status.as_u16(),
                body: answer
                    .body_mut()
                    .with_config()
                    .limit(MAX_BODY)
                    .read_to_string()
                    .map_err(|e| failure(&e))?,
            })
        }
    }

    fn failure(e: &Error) -> Failure {
        let unsent = match e {
            Error::Io(e) => matches!(
                e.kind(),
                ErrorKind::ConnectionRefused
                    | ErrorKind::HostUnreachable
                    | ErrorKind::NetworkUnreachable
            ),
            Error::Timeout(Timeout::Resolve | Timeout::Connect)
            | Error::HostNotFound
            | Error::ConnectionFailed => true,
            _ => false,
        };
        Failure {
            reason: e.to_string(),
            sent: !unsent,
        }
    }
}
