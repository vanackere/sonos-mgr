use std::collections::HashSet;

use roxmltree::{Document, Node};
use url::Url;

use crate::Error;
use crate::player::LocalName;

/// A room and the player that answers for it. A stereo pair or a home theatre
/// is one room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Room {
    /// The player's `RINCON_…` ID.
    pub player: String,
    /// The room's name in the Sonos app.
    pub name: String,
    /// The address of the player's description.
    pub location: Url,
}

/// Players that play together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// The player that takes the group's commands. The others follow it.
    pub coordinator: String,
    /// The address of the coordinator's description.
    pub location: Url,
    /// The rooms that can be heard, the coordinator's first. A Boost alone
    /// has none.
    pub rooms: Vec<Room>,
    /// Every player, including the ones Sonos hides: the second speaker of a
    /// stereo pair, surrounds and a Sub.
    pub players: Vec<String>,
}

impl Group {
    /// The names of its rooms, joined with ` + `.
    pub fn name(&self) -> String {
        let names: Vec<&str> = self.rooms.iter().map(|r| r.name.as_str()).collect();
        names.join(" + ")
    }

    /// Whether `player` is in the group.
    pub fn has(&self, player: &str) -> bool {
        self.players.iter().any(|p| p == player)
    }
}

/// Far more players than a household can have.
const MAX_PLAYERS: usize = 256;

/// Read a `ZoneGroupState` document, as `GetZoneGroupState` returns it. For
/// an event, use [`parse_event`](crate::parse_event).
pub fn parse_groups(state: &str) -> Result<Vec<Group>, Error> {
    let malformed = |reason: String| Error::Malformed {
        what: "GetZoneGroupState",
        reason,
    };
    let doc = Document::parse(state.trim()).map_err(|e| malformed(e.to_string()))?;
    // Older firmware sends `ZoneGroups` without the `ZoneGroupState` around it.
    let groups: Vec<Group> = doc
        .descendants()
        .find(|n| n.has_tag_name_local("ZoneGroups"))
        .ok_or_else(|| malformed("no ZoneGroups".to_owned()))?
        .children()
        .filter(|n| n.has_tag_name_local("ZoneGroup"))
        .map(group)
        // Refuse a partial answer. It would pass for rooms that left.
        .collect::<Result<_, _>>()
        .map_err(malformed)?;
    if groups.is_empty() {
        return Err(malformed("no zone groups".to_owned()));
    }
    // Anything on the network can answer, and each group takes requests.
    if groups.iter().map(|g| g.players.len()).sum::<usize>() > MAX_PLAYERS {
        return Err(malformed(format!("more than {MAX_PLAYERS} players")));
    }
    let mut seen = HashSet::new();
    for player in groups.iter().flat_map(|g| &g.players) {
        if !seen.insert(player) {
            return Err(malformed(format!("player {player} is listed twice")));
        }
    }
    Ok(groups)
}

/// An attribute of a zone group or of a member, which has to be there.
fn required<'a>(node: &Node<'a, '_>, name: &str) -> Result<&'a str, String> {
    node.attribute(name)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("{} without {name}", node.tag_name().name()))
}

fn location(member: &Node) -> Result<Url, String> {
    let location = required(member, "Location")?;
    Url::parse(location)
        .ok()
        .filter(|u| u.scheme() == "http" && u.has_host())
        .ok_or_else(|| format!("player at {location:?}"))
}

fn group(node: Node) -> Result<Group, String> {
    let coordinator = required(&node, "Coordinator")?;
    let members: Vec<Node> = node
        .children()
        .filter(|n| n.has_tag_name_local("ZoneGroupMember"))
        .collect();
    let lead = members
        .iter()
        .find(|m| m.attribute("UUID") == Some(coordinator))
        .ok_or_else(|| format!("group without its coordinator {coordinator}"))?;
    // The hidden speaker of a pair shares its room's name. A Boost makes no
    // sound.
    let heard = |m: &&Node| {
        m.attribute("Invisible") != Some("1") && m.attribute("IsZoneBridge") != Some("1")
    };
    let mut rooms: Vec<Room> = members
        .iter()
        .filter(heard)
        .map(|m| {
            Ok(Room {
                player: required(m, "UUID")?.to_owned(),
                name: required(m, "ZoneName")?.to_owned(),
                location: location(m)?,
            })
        })
        .collect::<Result<_, String>>()?;
    rooms.sort_by_key(|r| (r.player != coordinator, r.name.to_lowercase()));
    let players = members
        .iter()
        .flat_map(|m| {
            let satellites = m.children().filter(|n| n.has_tag_name_local("Satellite"));
            std::iter::once(*m).chain(satellites)
        })
        .map(|n| required(&n, "UUID").map(str::to_owned))
        .collect::<Result<_, _>>()?;
    Ok(Group {
        coordinator: coordinator.to_owned(),
        location: location(lead)?,
        rooms,
        players,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: &str = r#"<ZoneGroupState><ZoneGroups>
        <ZoneGroup Coordinator="RINCON_B" ID="RINCON_B:1">
          <ZoneGroupMember UUID="RINCON_A" Location="http://192.0.2.1:1400/d.xml" ZoneName="Attic"/>
          <ZoneGroupMember UUID="RINCON_B" Location="http://192.0.2.2:1400/d.xml" ZoneName="Den">
            <Satellite UUID="RINCON_SUB" Location="http://192.0.2.3:1400/d.xml" ZoneName="Den" Invisible="1"/>
          </ZoneGroupMember>
        </ZoneGroup>
        <ZoneGroup Coordinator="RINCON_L" ID="RINCON_L:1">
          <ZoneGroupMember UUID="RINCON_L" Location="http://192.0.2.4:1400/d.xml" ZoneName="Office"/>
          <ZoneGroupMember UUID="RINCON_R" Location="http://192.0.2.5:1400/d.xml" ZoneName="Office" Invisible="1"/>
        </ZoneGroup>
        <ZoneGroup Coordinator="RINCON_X" ID="RINCON_X:1">
          <ZoneGroupMember UUID="RINCON_X" Location="http://192.0.2.6:1400/d.xml" ZoneName="BOOST" IsZoneBridge="1"/>
        </ZoneGroup>
      </ZoneGroups><VanishedDevices/></ZoneGroupState>"#;

    #[test]
    fn a_household_past_all_reason_is_refused() {
        let group = |n: usize| {
            format!(
                r#"<ZoneGroup Coordinator="P{n}" ID="{n}"><ZoneGroupMember UUID="P{n}" Location="http://192.0.2.1:1400/xml/device_description.xml" ZoneName="{n}"/></ZoneGroup>"#
            )
        };
        let state = |n: usize| {
            let groups: String = (0..n).map(group).collect();
            format!("<ZoneGroups>{groups}</ZoneGroups>")
        };
        assert_eq!(
            parse_groups(&state(MAX_PLAYERS)).unwrap().len(),
            MAX_PLAYERS
        );
        assert!(parse_groups(&state(MAX_PLAYERS + 1)).is_err());
    }

    #[test]
    fn a_group_is_named_for_the_rooms_heard() {
        let groups = parse_groups(STATE).unwrap();
        let names: Vec<String> = groups.iter().map(Group::name).collect();
        assert_eq!(names, ["Den + Attic", "Office", ""]);
        assert_eq!(groups[0].players, ["RINCON_A", "RINCON_B", "RINCON_SUB"]);
        assert_eq!(groups[1].players, ["RINCON_L", "RINCON_R"]);
    }

    #[test]
    fn older_firmware_sends_the_groups_bare() {
        let bare = STATE
            .replace("<ZoneGroupState>", "")
            .replace("<VanishedDevices/></ZoneGroupState>", "");
        assert_eq!(parse_groups(&bare), parse_groups(STATE));
    }

    #[test]
    fn a_partial_answer_is_refused() {
        let no_address = STATE.replacen("Location=", "Elsewhere=", 1);
        let not_http = STATE.replacen("http://192.0.2.1:1400", "file://", 1);
        let twice = STATE.replace("RINCON_L", "RINCON_A");
        for bad in [
            "",
            "<ZoneGroups/>",
            "<other/>",
            &no_address,
            &not_http,
            &twice,
        ] {
            assert!(parse_groups(bad).is_err(), "{bad}");
        }
    }
}
