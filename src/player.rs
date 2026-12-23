use roxmltree::Document;
use url::Url;

use crate::Error;

/// The Sonos system a player runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Generation {
    /// The original Sonos system.
    S1,
    /// The current system.
    S2,
}

/// A player, as it describes itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Player {
    /// Its `RINCON_…` ID.
    pub id: String,
    /// The room it is in.
    pub room: String,
    /// Its model, `Sonos Beam` for example.
    pub model: String,
    /// The Sonos system it runs.
    pub generation: Generation,
    /// Its description's address.
    pub location: Url,
}

/// The name of the description, for errors.
pub(crate) const DESCRIPTION: &str = "device description";

impl Player {
    pub(crate) fn parse(doc: &str, location: &Url) -> Result<Self, Error> {
        let malformed = |reason: String| Error::Malformed {
            what: DESCRIPTION,
            reason,
        };
        let doc = Document::parse(doc).map_err(|e| malformed(e.to_string()))?;
        // The root device is the player. Those it embeds, its renderer and
        // its server, have fields of the same names.
        let device = doc
            .root_element()
            .children()
            .find(|n| n.has_tag_name_local("device"))
            .ok_or_else(|| malformed("no device".to_owned()))?;
        let field = |name: &str| {
            device
                .children()
                .find(|n| n.has_tag_name_local(name))
                .and_then(|n| n.text())
        };
        let id = field("UDN")
            .and_then(|udn| udn.strip_prefix("uuid:"))
            .filter(|id| id.starts_with("RINCON_"))
            .ok_or_else(|| malformed("not a Sonos player".to_owned()))?;
        Ok(Self {
            id: id.to_owned(),
            room: field("roomName").unwrap_or_default().to_owned(),
            model: field("modelName").unwrap_or_default().to_owned(),
            generation: match field("swGen").and_then(|g| g.parse::<u32>().ok()) {
                Some(2..) => Generation::S2,
                _ => Generation::S1,
            },
            location: location.clone(),
        })
    }
}

/// Names compared without their namespace, which differs between documents.
pub(crate) trait LocalName {
    fn has_tag_name_local(&self, name: &str) -> bool;
}

impl LocalName for roxmltree::Node<'_, '_> {
    fn has_tag_name_local(&self, name: &str) -> bool {
        self.is_element() && self.tag_name().name() == name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_player_is_the_root_device() {
        let at = Url::parse("http://192.0.2.1:1400/xml/device_description.xml").unwrap();
        let doc = |sw: &str| {
            format!(
                r#"<root xmlns="urn:schemas-upnp-org:device-1-0"><device>
                <UDN>uuid:RINCON_A01400</UDN><roomName>Den</roomName>
                <modelName>Sonos Beam</modelName>{sw}
                <deviceList><device><UDN>uuid:RINCON_A01400_MR</UDN></device></deviceList>
                </device></root>"#
            )
        };
        let player = Player::parse(&doc("<swGen>2</swGen>"), &at).unwrap();
        assert_eq!(
            (player.id.as_str(), player.room.as_str()),
            ("RINCON_A01400", "Den")
        );
        assert_eq!(player.generation, Generation::S2);
        assert_eq!(
            Player::parse(&doc(""), &at).unwrap().generation,
            Generation::S1
        );
        assert!(Player::parse("<root><device><UDN>uuid:tv</UDN></device></root>", &at).is_err());
    }
}
