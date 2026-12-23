# sonos-mgr

Group Sonos rooms, set their volumes and follow the music between them, from Rust.

It uses UPnP on port 1400 to control players over the local network. No account or cloud API is required.

```rust
use std::time::Duration;

for household in sonos_mgr::discover(Duration::from_secs(2))? {
    let kitchen = household.room("Kitchen")?;
    let office = household.room("Office")?;
    let group = household.join(&office.player, &kitchen.player)?;
    household.set_volume(&office.player, 20)?;
    household.set_group_volume(&group.coordinator, 30)?;
    household.leave(&office.player, &group.coordinator)?;
}
```

`cargo run --example rooms` lists your rooms and changes nothing.

## What it does

- **Rooms and groups.** A stereo pair or a home theatre is one room. `join`, `leave` and `keep_only` wait until the household reports the change.
- **Volume.** Set individual room volumes or adjust the whole group. Group volume keeps the balance between rooms, even through silence, as long as the same `Household` is used, the group does not change and no room is set on its own. A room that does not answer is left out.
- **Following.** When someone takes the coordinator out of its group, another room continues playing the same URL. `follow` identifies the new coordinator.
- **Formats.** `mime_type` gives the MIME type to announce, and `Limits` tells whether a file has to be converted first, from its sample rate, channel count and bit depth. A player may accept `Play` for a 96 kHz file and stay silent.
- **Events.** `parse_event` reads the groups and volumes from a UPnP event.

## What it does not do

- Play, pause or queue music. Use a UPnP library to control the coordinator. `Group::location` points to its device description.
- Subscribe to events, which takes an HTTP server. Call `Household::refresh` when your `ZoneGroupTopology` subscription fires, or on a timer.
- Discover players across networks. Use `Household::at` with a known player address.

Network calls block. HTTP requests go through `ureq` by default. To use another client, implement `Http` and pass it to `discover_with` or `Household::at_with`. Turn default features off to leave `ureq` out. Sonos does not support the local UPnP services officially, and the Sonos app has a setting that turns them off.

## Licence

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

This project is not affiliated with Sonos, Inc.
