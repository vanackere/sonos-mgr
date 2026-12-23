# Changelog

All notable changes to `sonos-mgr` are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

## [0.2.0] - 2026-12-23

### Added

- Implement `Http` to use your own HTTP client, with `Request`, `Response` and
  `Failure`. Pass it to `discover_with` or `Household::at_with`.
- `Error::NotLeading` means the player leads no group.

### Changed

- **Breaking (API):** `leave` and `keep_only` now take the coordinator as a second
  argument. `set_group_volume` requires the coordinator. All three reject a
  player that leads no group, to avoid changing the wrong group.
- **Breaking (API):** `discover` and `Household::at` need the `ureq` feature, on
  by default. Turn default features off to leave `ureq` out.
- If the room has already left, `leave` returns the group the coordinator
  still leads.
- `group_volume` and `set_group_volume` skip rooms unreachable when reading
  volumes. At least one must answer. Returning rooms regain their share.
- After a split, `follow` gives the new coordinator at least a second to report
  what it plays before giving up.
- `refresh` first asks the player that last reported the groups.
- `parse_groups` rejects households of more than 256 players.

## [0.1.0] - 2026-12-23

### Added

- `discover` finds Sonos households on the network. `Household::at` connects by
  player address.
- `join`, `leave` and `keep_only` change groups and wait until the household
  reports the change.
- `volume` and `set_volume` act on one room, `group_volume` and
  `set_group_volume` on a whole group. Its rooms keep their balance through
  silence.
- `follow` finds the new coordinator when someone changes a group elsewhere.
- `Limits` and `mime_type` tell what a player can play. `parse_event` reads UPnP
  events.

[Unreleased]: https://github.com/vanackere/sonos-mgr/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/vanackere/sonos-mgr/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/vanackere/sonos-mgr/releases/tag/v0.1.0
