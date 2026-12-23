//! List the rooms of each household, by group. Changes nothing.
//!
//! `cargo run --example rooms [player address]…`

use std::time::Duration;

use sonos_mgr::{Error, Household, discover};

fn main() -> Result<(), Error> {
    let players: Vec<String> = std::env::args().skip(1).collect();
    let households = if players.is_empty() {
        discover(Duration::from_secs(2))?
    } else {
        players
            .iter()
            .map(|p| Household::at(p))
            .collect::<Result<_, _>>()?
    };
    for household in households {
        for group in household.groups() {
            println!("{}", group.name());
            for room in &group.rooms {
                let player = household.player(&room.player)?;
                println!(
                    "  {}: {}, {:?}, volume {}",
                    room.name,
                    player.model,
                    player.generation,
                    household.volume(&room.player)?
                );
            }
        }
    }
    Ok(())
}
