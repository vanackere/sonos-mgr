/// What can go wrong between here and a player.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The request failed or ran out of time. The player may be off, or busy
    /// changing groups.
    #[error("no answer from {host}: {reason}")]
    Unreachable {
        /// The player's address.
        host: String,
        /// What the connection reported.
        reason: String,
        /// Whether the player may have received the request, and acted on it.
        sent: bool,
    },
    /// The player answered with a UPnP error, such as 701 for a transition
    /// it cannot make now or 800 for a command only a coordinator takes.
    #[error("the player refused {action} (error {code})")]
    Refused {
        /// The UPnP action, or the document asked for.
        action: &'static str,
        /// The UPnP error code, or the HTTP status if there was none.
        code: u32,
    },
    /// An answer, or the address given, could not be read.
    #[error("invalid {what}: {reason}")]
    Malformed {
        /// What was read.
        what: &'static str,
        /// What is wrong with it.
        reason: String,
    },
    /// No room of the household, or of the group given, has this player ID or
    /// name.
    #[error("unknown room or player ID: {0}")]
    UnknownRoom(String),
    /// The room is alone in its group, so it has nothing to leave.
    #[error("{0} is the only room in its group")]
    OnlyRoom(String),
    /// This player leads no group, or not any more.
    #[error("player {0} does not lead a group")]
    NotLeading(String),
    /// The players did not report the change in time, or someone else changed
    /// the group meanwhile.
    #[error("Sonos did not confirm the group change")]
    Unconfirmed,
    /// The network could not be searched.
    #[error("cannot search the network: {0}")]
    Search(String),
}

impl Error {
    /// Whether the player certainly did not act on the request.
    pub(crate) fn changed_nothing(&self) -> bool {
        matches!(
            self,
            Self::Refused { .. } | Self::Unreachable { sent: false, .. }
        )
    }
}
