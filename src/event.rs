use roxmltree::Document;

use crate::player::LocalName;
use crate::{Error, Group, parse_groups};

/// What a player reports to those who subscribe to its events. A field is
/// `None` if the event does not mention it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Event {
    /// The groups of the household, from `ZoneGroupTopology`.
    pub groups: Option<Vec<Group>>,
    /// The volume of the group, from `GroupRenderingControl` on its
    /// coordinator.
    pub group_volume: Option<u8>,
    /// The volume of the player's room, from `RenderingControl`.
    pub volume: Option<u8>,
}

/// Read the body of a `NOTIFY` request. Subscribing and receiving the
/// requests is up to the caller.
pub fn parse_event(body: &str) -> Result<Event, Error> {
    let doc = document(body)?;
    let mut event = Event::default();
    let variables = doc
        .root_element()
        .children()
        .filter(|n| n.has_tag_name_local("property"))
        .flat_map(|p| p.children())
        .filter(|n| n.is_element());
    for variable in variables {
        let text = variable.text().unwrap_or_default();
        match variable.tag_name().name() {
            "ZoneGroupState" => event.groups = Some(parse_groups(text)?),
            "GroupVolume" => event.group_volume = Some(volume(text)?),
            // A document of its own, shared with `AVTransport`.
            "LastChange" => {
                let changes = document(text)?;
                let master = changes.descendants().find(|n| {
                    n.has_tag_name_local("Volume") && n.attribute("channel") == Some("Master")
                });
                if let Some(master) = master {
                    event.volume = Some(volume(master.attribute("val").unwrap_or_default())?);
                }
            }
            _ => {}
        }
    }
    Ok(event)
}

fn document(text: &str) -> Result<Document<'_>, Error> {
    Document::parse(text.trim()).map_err(|e| malformed(e.to_string()))
}

fn volume(text: &str) -> Result<u8, Error> {
    text.trim()
        .parse()
        .ok()
        .filter(|v| *v <= 100)
        .ok_or_else(|| malformed(format!("volume {text:?}")))
}

fn malformed(reason: String) -> Error {
    Error::Malformed {
        what: "event",
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(variables: &str) -> Result<Event, Error> {
        parse_event(&format!(
            r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">{variables}</e:propertyset>"#
        ))
    }

    #[test]
    fn groups_come_with_the_event() {
        let changed = event(
            "<e:property><ZoneGroupState>&lt;ZoneGroupState&gt;&lt;ZoneGroups&gt;\
             &lt;ZoneGroup Coordinator=&quot;RINCON_A&quot;&gt;\
             &lt;ZoneGroupMember UUID=&quot;RINCON_A&quot; ZoneName=&quot;Den &amp;amp; Bar&quot; \
             Location=&quot;http://192.0.2.1:1400/d.xml&quot;/&gt;\
             &lt;/ZoneGroup&gt;&lt;/ZoneGroups&gt;&lt;/ZoneGroupState&gt;</ZoneGroupState></e:property>\
             <e:property><ZonePlayerUUIDsInGroup>RINCON_A</ZonePlayerUUIDsInGroup></e:property>",
        )
        .unwrap();
        assert_eq!(changed.groups.unwrap()[0].name(), "Den & Bar");
        assert_eq!((changed.group_volume, changed.volume), (None, None));
    }

    #[test]
    fn the_volume_of_a_group_is_not_that_of_a_room() {
        let group = event(
            "<e:property><GroupVolume>31</GroupVolume></e:property>\
             <e:property><GroupMute>0</GroupMute></e:property>",
        );
        let room = event(
            "<e:property><LastChange>&lt;Event xmlns=&quot;urn:schemas-upnp-org:metadata-1-0/RCS/&quot;&gt;\
             &lt;InstanceID val=&quot;0&quot;&gt;&lt;Volume channel=&quot;LF&quot; val=&quot;100&quot;/&gt;\
             &lt;Volume channel=&quot;Master&quot; val=&quot;22&quot;/&gt;&lt;/InstanceID&gt;&lt;/Event&gt;\
             </LastChange></e:property>",
        );
        let volumes = |e: Result<Event, Error>| e.map(|e| (e.group_volume, e.volume)).unwrap();
        assert_eq!(volumes(group), (Some(31), None));
        assert_eq!(volumes(room), (None, Some(22)));
    }

    #[test]
    fn an_event_about_something_else_says_nothing() {
        let other = event("<e:property><AlarmRunSequence>1</AlarmRunSequence></e:property>");
        assert_eq!(other, Ok(Event::default()));
    }

    #[test]
    fn what_cannot_be_read_is_an_error() {
        for variables in [
            "<e:property><GroupVolume>loud</GroupVolume></e:property>",
            "<e:property><GroupVolume>101</GroupVolume></e:property>",
            "<e:property><LastChange>&lt;Event</LastChange></e:property>",
            "<e:property><ZoneGroupState/></e:property>",
        ] {
            assert!(event(variables).is_err(), "{variables}");
        }
        assert!(parse_event("").is_err());
    }
}
