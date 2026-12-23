//! Group Sonos rooms, set their volumes and follow the music between them.
//!
//! The players are driven over the local network with the UPnP services they
//! expose on port 1400. No account or cloud API is involved.
//!
//! ```no_run
//! # #[cfg(feature = "ureq")] {
//! use std::time::Duration;
//!
//! # fn main() -> Result<(), sonos_mgr::Error> {
//! for household in sonos_mgr::discover(Duration::from_secs(2))? {
//!     let kitchen = household.room("Kitchen")?;
//!     let office = household.room("Office")?;
//!     let group = household.join(&office.player, &kitchen.player)?;
//!     println!("{}", group.name());
//!     household.set_volume(&office.player, 20)?;
//! }
//! # Ok(())
//! # }
//! # }
//! ```
//!
//! Network calls block. Group changes wait for the household to confirm them.
//!
//! Requests to players go through `ureq` by default. To use another HTTP
//! client, implement [`Http`].

#![cfg_attr(test, allow(clippy::unwrap_used))]

mod discover;
mod error;
mod event;
mod format;
mod household;
mod http;
mod player;
mod soap;
mod topology;

#[cfg(feature = "ureq")]
pub use discover::discover;
pub use discover::discover_with;
pub use error::Error;
pub use event::{Event, parse_event};
pub use format::{Excess, Limits, mime_type};
pub use household::{Followed, Household};
pub use http::{Failure, Http, Request, Response};
pub use player::{Generation, Player};
pub use topology::{Group, Room, parse_groups};
