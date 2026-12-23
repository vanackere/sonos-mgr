//! The public API against simulated players.

#![allow(clippy::unwrap_used, clippy::panic)]

mod fake;

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use fake::Fake;
use sonos_mgr::{Error, Failure, Followed, Generation, Household, Http, Request, Response};

const A: &str = "RINCON_A";
const B: &str = "RINCON_B";
const C: &str = "RINCON_C";
const D: &str = "RINCON_D";
const WAIT: Duration = Duration::from_millis(1200);
const URL: &str = "http://192.0.2.1/track.flac";

fn start(groups: &[&[&str]]) -> (Fake, Household) {
    let fake = Fake::start(groups);
    let household = Household::at(&fake.location(groups[0][0])).unwrap();
    (fake, household)
}

#[test]
fn rooms_are_found_by_name_or_player() {
    let (_fake, h) = start(&[&[B, A], &[C]]);
    let names: Vec<String> = h.groups().iter().map(|g| g.name()).collect();
    assert_eq!(names, ["B + A", "C"]);
    assert_eq!(h.room("c").unwrap().player, C);
    assert_eq!(h.room(C).unwrap().name, "C");
    assert_eq!(h.room("Z"), Err(Error::UnknownRoom("Z".into())));
    assert_eq!(h.player(A).unwrap().generation, Generation::S2);
}

#[test]
fn a_room_joins_and_leaves() {
    let (fake, h) = start(&[&[A], &[B, C]]);
    // B leads C, which stays behind.
    assert_eq!(h.join(B, A).unwrap().name(), "A + B");
    assert_eq!(h.group_of(C).unwrap().name(), "C");
    // It is there already, so nothing is sent.
    let told = fake.state().told.len();
    assert_eq!(h.join(B, A).unwrap().name(), "A + B");
    assert_eq!(fake.state().told.len(), told);

    assert_eq!(h.leave(B, A).unwrap().name(), "A");
    // It has left already, so nothing is sent.
    let told = fake.state().told.len();
    assert_eq!(h.leave(B, A).unwrap().name(), "A");
    assert_eq!(fake.state().told.len(), told);
    assert_eq!(h.leave(B, B), Err(Error::OnlyRoom("B".into())));
}

#[test]
fn a_group_outlives_its_coordinator() {
    let (_fake, h) = start(&[&[A, B, C]]);
    let left = h.leave(A, A).unwrap();
    assert_eq!(
        (left.coordinator.as_str(), left.name().as_str()),
        (B, "B + C")
    );
}

#[test]
fn a_room_is_kept_playing_alone() {
    for keep in [A, C] {
        let (fake, h) = start(&[&[A, B, C]]);
        fake.state().uris.insert(A.into(), URL.into());
        let group = h.keep_only(keep, A).unwrap();
        assert_eq!(group.coordinator, keep);
        assert_eq!(group.rooms.len(), 1);
        assert_eq!(h.groups().len(), 3);
        assert_eq!(fake.state().uris[keep], URL);
        let handed_over = fake.told("DelegateGroupCoordinationTo");
        assert_eq!(handed_over.len(), usize::from(keep != A));
    }
}

#[test]
fn the_music_is_followed_to_the_next_coordinator() {
    let (fake, h) = start(&[&[A, B]]);
    let players = [A.to_owned(), B.to_owned()];
    let follow = || h.follow(A, &players, WAIT, |uri| uri == URL).unwrap();
    fake.state().uris.insert(A.into(), URL.into());
    assert!(matches!(follow(), Followed::Stayed(g) if g.rooms.len() == 2));
    fake.state().take_out(A);
    assert!(matches!(follow(), Followed::Moved(g) if g.coordinator == B));
    // Someone plays something else there.
    fake.state()
        .uris
        .insert(B.into(), "http://192.0.2.1/other".into());
    assert!(matches!(follow(), Followed::Stayed(g) if g.coordinator == A));
}

#[test]
fn a_new_coordinator_slow_to_answer_is_waited_for() {
    let (fake, h) = start(&[&[A, B]]);
    let players = [A.to_owned(), B.to_owned()];
    {
        let mut state = fake.state();
        state.uris.insert(A.into(), URL.into());
        state.take_out(A);
        state.away.push(B.into());
    }
    thread::scope(|s| {
        let followed = s.spawn(|| h.follow(A, &players, WAIT, |uri| uri == URL));
        thread::sleep(Duration::from_millis(1500));
        assert!(!followed.is_finished());
        fake.state().away.clear();
        assert!(matches!(followed.join().unwrap(), Ok(Followed::Moved(g)) if g.coordinator == B));
    });
}

#[test]
fn a_room_has_a_volume_of_its_own() {
    let (fake, h) = start(&[&[A, B]]);
    h.set_volume(B, 45).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (20, 45));
    h.set_volume(B, 200).unwrap();
    assert_eq!(fake.state().volumes[B], 100);
}

#[test]
fn a_group_keeps_its_balance_through_silence() {
    let (fake, h) = start(&[&[A, B]]);
    h.set_volume(B, 60).unwrap();
    for volume in [20, 0, 40] {
        h.set_group_volume(A, volume).unwrap();
    }
    assert_eq!(h.group_volume(A).unwrap(), 40);
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (20, 60));
    // Someone changes the balance elsewhere.
    fake.state().volumes.insert(A.into(), 60);
    h.set_group_volume(A, 30).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (30, 30));
}

#[test]
fn any_player_can_tell_the_groups() {
    let (fake, h) = start(&[&[A], &[B]]);
    fake.state().away.push(A.into());
    assert!(!h.refresh().unwrap());
    fake.state().away.push(B.into());
    assert!(matches!(h.refresh(), Err(Error::Unreachable { .. })));
}

#[test]
fn a_change_reported_late_is_waited_for() {
    let (fake, h) = start(&[&[A], &[B, C]]);
    fake.state().lag = 3;
    // B has to stand alone before it can follow A.
    assert_eq!(h.join(B, A).unwrap().name(), "A + B");
    assert_eq!(h.leave(A, A).unwrap().coordinator, B);

    // A may hand over only once B has left.
    let (fake, h) = start(&[&[A, B, C]]);
    fake.state().lag = 2;
    assert_eq!(h.keep_only(C, A).unwrap().name(), "C");

    let (fake, h) = start(&[&[A, B]]);
    {
        let mut state = fake.state();
        state.uris.insert(A.into(), URL.into());
        state.lag = 3;
        state.take_out(A);
    }
    let players = [A.to_owned(), B.to_owned()];
    let followed = h.follow(A, &players, WAIT, |uri| uri == URL);
    assert!(matches!(followed, Ok(Followed::Moved(g)) if g.coordinator == B));
}

#[test]
fn a_change_that_fails_half_way_is_known() {
    let (fake, h) = start(&[&[A, B, C]]);
    fake.state().away.push(C.into());
    assert!(matches!(h.keep_only(A, A), Err(Error::Unreachable { .. })));
    h.refresh().unwrap();
    assert_eq!(h.group_of(A).unwrap().name(), "A + C");
}

#[test]
fn another_groups_volume_leaves_the_balance_alone() {
    let (_fake, h) = start(&[&[A, B], &[C]]);
    h.set_volume(B, 60).unwrap();
    h.set_group_volume(A, 0).unwrap();
    h.set_volume(C, 5).unwrap();
    h.set_group_volume(A, 40).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (20, 60));
}

#[test]
fn a_room_at_its_loudest_keeps_its_balance() {
    let (_fake, h) = start(&[&[A, B]]);
    h.set_volume(B, 60).unwrap();
    // B stops at 100, so the group reports 75.
    h.set_group_volume(A, 100).unwrap();
    assert_eq!(h.group_volume(A).unwrap(), 75);
    h.set_group_volume(A, 40).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (20, 60));
}

#[test]
fn a_group_volume_goes_to_the_coordinator_of_the_moment() {
    let (fake, h) = start(&[&[A, B]]);
    fake.state().take_out(A);
    h.set_group_volume(B, 50).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (20, 50));
}

#[test]
fn a_player_with_the_music_loaded_is_not_taken_for_the_one_playing() {
    let (fake, h) = start(&[&[A], &[B], &[C]]);
    {
        let mut state = fake.state();
        state.uris.insert(B.into(), URL.into());
        state.uris.insert(C.into(), URL.into());
        state.stopped.push(B.into());
    }
    let players = [A.to_owned(), B.to_owned(), C.to_owned()];
    let follow = || h.follow(A, &players, Duration::ZERO, |uri| uri == URL);
    assert!(matches!(follow(), Ok(Followed::Moved(g)) if g.coordinator == C));
    fake.state().stopped.push(C.into());
    assert!(matches!(follow(), Ok(Followed::Moved(_))));
}

#[test]
fn a_balance_changed_elsewhere_is_kept() {
    let (fake, h) = start(&[&[A, B]]);
    h.set_volume(B, 60).unwrap();
    h.set_group_volume(A, 40).unwrap();
    // The average stays the same.
    for player in [A, B] {
        fake.state().volumes.insert(player.into(), 40);
    }
    h.set_group_volume(A, 30).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (30, 30));
}

#[test]
fn a_refused_volume_change_keeps_the_balance() {
    let (fake, h) = start(&[&[A, B]]);
    h.set_volume(B, 60).unwrap();
    h.set_group_volume(A, 0).unwrap();
    fake.state().refusing = Some((B.into(), "SetVolume".into()));
    assert!(h.set_volume(B, 30).is_err());
    fake.state().refusing = None;
    h.set_group_volume(A, 40).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (20, 60));
}

#[test]
fn a_volume_change_without_an_answer_is_judged_by_the_volumes() {
    let (fake, h) = start(&[&[A, B]]);
    h.set_volume(B, 60).unwrap();
    h.set_group_volume(A, 0).unwrap();
    // The request is lost.
    fake.state().away.push(B.into());
    assert!(h.set_volume(B, 30).is_err());
    fake.state().away.clear();
    h.set_group_volume(A, 40).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (20, 60));
    // The answer is lost.
    h.set_group_volume(A, 0).unwrap();
    fake.state().mute = Some((B.into(), "SetVolume".into()));
    assert!(h.set_volume(B, 30).is_err());
    fake.state().mute = None;
    h.set_group_volume(A, 15).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (0, 30));
}

#[test]
fn a_fault_is_an_error_whatever_its_status() {
    let (fake, h) = start(&[&[A]]);
    fake.state().faulty.push("SetVolume".into());
    let refused = Error::Refused {
        action: "SetVolume",
        code: 501,
    };
    assert_eq!(h.set_volume(A, 10), Err(refused));
}

#[test]
fn a_room_silenced_stays_silent_when_it_stops_answering() {
    let (fake, h) = start(&[&[A, B]]);
    h.set_volume(B, 60).unwrap();
    h.set_group_volume(A, 40).unwrap();
    h.set_volume(B, 0).unwrap();
    fake.state().away.push(B.into());
    // Here or in the Sonos app, B was silenced, and it cannot say so.
    h.set_group_volume(A, 30).unwrap();
    assert_eq!(fake.state().volumes[A], 30);
    assert_eq!(fake.state().volumes[B], 0);
}

#[test]
fn a_room_that_does_not_answer_holds_up_no_other() {
    let (fake, h) = start(&[&[A, B]]);
    let volumes = || {
        let state = fake.state();
        (state.volumes[A], state.volumes[B])
    };
    h.set_volume(B, 60).unwrap();
    h.set_group_volume(A, 40).unwrap();
    fake.state().away.push(B.into());
    h.set_group_volume(A, 0).unwrap();
    assert_eq!(volumes(), (0, 60));
    // Back, it takes its share again.
    fake.state().away.clear();
    h.set_group_volume(A, 20).unwrap();
    assert_eq!(volumes(), (10, 30));
}

#[test]
fn a_room_that_comes_back_finds_its_share() {
    let lost_and_back = |a: u8, b: u8, steps: &[(bool, u8)]| {
        let (fake, h) = start(&[&[A, B]]);
        fake.state().volumes.extend([(A.into(), a), (B.into(), b)]);
        for (away, volume) in steps {
            fake.state().away = if *away { vec![B.into()] } else { vec![] };
            h.set_group_volume(A, *volume).unwrap();
        }
        let state = fake.state();
        (state.volumes[A], state.volumes[B])
    };
    // A is silent next to B, and stays so on its own.
    assert_eq!(lost_and_back(0, 60, &[(false, 30), (true, 30)]), (0, 60));
    // B answers for the first time once A is silenced.
    assert_eq!(lost_and_back(20, 60, &[(true, 0), (false, 40)]), (20, 60));
    // Or once A is louder.
    assert_eq!(lost_and_back(20, 60, &[(true, 60), (false, 30)]), (30, 30));
}

#[test]
fn a_room_set_on_its_own_counts_though_it_was_missing() {
    let (fake, h) = start(&[&[A, B]]);
    fake.state().away.push(B.into());
    h.set_group_volume(A, 0).unwrap();
    fake.state().away.clear();
    h.set_volume(B, 60).unwrap();
    h.set_group_volume(A, 40).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (0, 80));
}

#[test]
fn rooms_that_come_back_together_find_their_share() {
    let (fake, h) = start(&[&[A, B, C]]);
    for (room, volume) in [(A, 20), (B, 60), (C, 40)] {
        fake.state().volumes.insert(room.into(), volume);
    }
    fake.state().away = vec![C.into()];
    h.set_group_volume(A, 40).unwrap();
    fake.state().away = vec![B.into(), C.into()];
    h.set_group_volume(A, 0).unwrap();
    fake.state().away.clear();
    h.set_group_volume(A, 40).unwrap();
    let state = fake.state();
    let volumes = [A, B, C].map(|room| state.volumes[room]);
    assert_eq!(volumes, [20, 60, 40]);
}

#[test]
fn a_volume_taken_without_an_answer_is_known_when_the_room_comes_back() {
    let (fake, h) = start(&[&[A, B]]);
    h.set_volume(B, 60).unwrap();
    h.set_group_volume(A, 40).unwrap();
    // B takes the silence, but its answer is lost.
    fake.state().mute = Some((B.into(), "SetVolume".into()));
    assert!(h.set_group_volume(A, 0).is_err());
    fake.state().mute = None;
    fake.state().away.push(B.into());
    h.set_group_volume(A, 30).unwrap();
    fake.state().away.clear();
    h.set_group_volume(A, 40).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (20, 60));
}

#[test]
fn a_group_somebody_else_made_is_left_alone() {
    // Asked for in A's group, B is in D's by then.
    let (fake, h) = start(&[&[A, B], &[D, C]]);
    fake.state().regroup(B, D);
    let groups = fake.state().groups.clone();
    assert_eq!(h.leave(B, A).unwrap().name(), "A");
    assert_eq!(h.keep_only(B, A), Err(Error::UnknownRoom(B.into())));
    assert_eq!(fake.state().groups, groups);
    // So is A.
    fake.state().regroup(A, D);
    assert_eq!(h.leave(B, A), Err(Error::NotLeading(A.into())));
    assert_eq!(h.set_group_volume(A, 50), Err(Error::NotLeading(A.into())));
    assert_eq!(h.volume(C).unwrap(), 20);
}

#[test]
fn a_new_coordinator_slow_to_tell_what_it_plays_is_found() {
    let (fake, h) = start(&[&[A, B]]);
    fake.state().take_out(A);
    let players = [A.to_owned(), B.to_owned()];
    let followed = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(400));
            fake.state().uris.insert(B.into(), URL.into());
        });
        h.follow(A, &players, Duration::ZERO, |uri| uri == URL)
    });
    assert!(matches!(followed, Ok(Followed::Moved(g)) if g.coordinator == B));
}

#[test]
fn a_change_by_someone_else_meanwhile_is_not_taken_for_ours() {
    // Someone takes B out just after the command is taken.
    let (fake, h) = start(&[&[A, B, C]]);
    fake.state().meanwhile = Some(Box::new(|state| state.take_out(B)));
    assert_eq!(h.leave(C, A).unwrap().coordinator, A);

    // The coordinator goes to D's group, and leads no more.
    let (fake, h) = start(&[&[A, B, C], &[D]]);
    fake.state().meanwhile = Some(Box::new(|state| state.regroup(A, D)));
    assert_eq!(h.leave(C, A), Err(Error::Unconfirmed));

    // The room left behind follows D by then.
    let (fake, h) = start(&[&[A, B], &[D]]);
    fake.state().meanwhile = Some(Box::new(|state| state.regroup(B, D)));
    assert_eq!(h.leave(A, A), Err(Error::Unconfirmed));

    // C goes to D's group before its turn to be taken out.
    let (fake, h) = start(&[&[A, B, C], &[D]]);
    fake.state().meanwhile = Some(Box::new(|state| state.regroup(C, D)));
    assert_eq!(h.keep_only(A, A).unwrap().name(), "A");
    assert!(fake.state().groups.contains(&vec![D.into(), C.into()]));

    // The others are split up, and either part may have the music.
    let (fake, h) = start(&[&[A, B, C]]);
    fake.state().meanwhile = Some(Box::new(|state| state.take_out(C)));
    assert_eq!(h.leave(A, A), Err(Error::Unconfirmed));

    // C is moved to D's group, which stays as it is.
    let (fake, h) = start(&[&[A, B, C], &[D]]);
    fake.state().meanwhile = Some(Box::new(|state| state.regroup(C, D)));
    assert_eq!(h.keep_only(C, A), Err(Error::Unconfirmed));
    assert!(fake.state().groups.contains(&vec![D.into(), C.into()]));
}

#[test]
fn a_group_that_stays_keeps_the_music() {
    let (fake, h) = start(&[&[A], &[B]]);
    {
        let mut state = fake.state();
        state.uris.insert(A.into(), URL.into());
        state.uris.insert(B.into(), URL.into());
        state.stopped.push(B.into());
    }
    let players = [A.to_owned(), B.to_owned()];
    let followed = h.follow(A, &players, Duration::ZERO, |uri| uri == URL);
    assert!(matches!(followed, Ok(Followed::Stayed(g)) if g.coordinator == A));
}

#[test]
fn a_handover_is_looked_for_until_the_wait_is_over() {
    let (fake, h) = start(&[&[A, B]]);
    {
        let mut state = fake.state();
        state.uris.insert(A.into(), URL.into());
        state.lag = 1;
        state.take_out(A);
    }
    let players = [A.to_owned(), B.to_owned()];
    // Shorter than the time between two looks.
    let followed = h.follow(A, &players, Duration::from_millis(200), |uri| uri == URL);
    assert!(matches!(followed, Ok(Followed::Moved(g)) if g.coordinator == B));
}

#[test]
fn the_music_is_found_without_the_coordinator_that_left() {
    let (fake, h) = start(&[&[A, B]]);
    {
        let mut state = fake.state();
        state.uris.insert(A.into(), URL.into());
        state.take_out(A);
        // A is switched off, and B stops.
        state.groups.retain(|g| *g != [A]);
        state.away.push(A.into());
        state.stopped.push(B.into());
    }
    let players = [A.to_owned(), B.to_owned()];
    let followed = h.follow(A, &players, Duration::ZERO, |uri| uri == URL);
    assert!(matches!(followed, Ok(Followed::Moved(g)) if g.coordinator == B));
}

#[test]
fn a_room_that_has_just_joined_takes_part_in_the_volume() {
    let (_fake, h) = start(&[&[A], &[B]]);
    h.set_volume(B, 60).unwrap();
    h.join(B, A).unwrap();
    // 10 and 30 average 20.
    h.set_group_volume(A, 20).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (10, 30));
}

#[test]
fn a_group_volume_that_fails_half_way_can_be_finished() {
    let (fake, h) = start(&[&[A, B]]);
    h.set_volume(B, 60).unwrap();
    fake.state().refusing = Some((B.into(), "SetVolume".into()));
    assert!(h.set_group_volume(A, 0).is_err());
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (0, 60));
    fake.state().refusing = None;
    h.set_group_volume(A, 0).unwrap();
    h.set_group_volume(A, 40).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (20, 60));
}

#[test]
fn a_volume_taken_without_an_answer_is_not_taken_for_a_change() {
    let (fake, h) = start(&[&[A, B]]);
    h.set_volume(B, 60).unwrap();
    h.set_group_volume(A, 0).unwrap();
    fake.state().mute = Some((A.into(), "SetVolume".into()));
    let lost = h.set_group_volume(A, 40);
    assert!(matches!(lost, Err(Error::Unreachable { sent: true, .. })));
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (20, 0));
    fake.state().mute = None;
    h.set_group_volume(A, 40).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (20, 60));
}

#[test]
fn a_room_set_and_set_back_starts_the_balance_over() {
    let (_fake, h) = start(&[&[A, B]]);
    h.set_volume(B, 60).unwrap();
    h.set_group_volume(A, 0).unwrap();
    h.set_volume(B, 10).unwrap();
    h.set_volume(B, 0).unwrap();
    h.set_group_volume(A, 40).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (40, 40));
}

#[test]
fn a_room_silenced_after_a_refusal_stays_silent() {
    let (fake, h) = start(&[&[A, B]]);
    h.set_volume(A, 80).unwrap();
    h.set_volume(B, 20).unwrap();
    fake.state().refusing = Some((A.into(), "SetVolume".into()));
    assert!(h.set_group_volume(A, 0).is_err());
    fake.state().refusing = None;
    // Someone silences A in the Sonos app.
    fake.state().volumes.insert(A.into(), 0);
    h.set_group_volume(A, 40).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (0, 80));
}

#[test]
fn a_room_set_to_the_volume_it_had_starts_the_balance_over() {
    let (fake, h) = start(&[&[A, B]]);
    h.set_volume(A, 80).unwrap();
    h.set_volume(B, 20).unwrap();
    fake.state().refusing = Some((B.into(), "SetVolume".into()));
    assert!(h.set_group_volume(A, 0).is_err());
    fake.state().refusing = None;
    // Someone turns A up in the Sonos app, and it is silenced here.
    fake.state().volumes.insert(A.into(), 30);
    h.set_volume(A, 0).unwrap();
    h.set_group_volume(A, 40).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (0, 80));
}

#[test]
fn a_group_made_anew_has_a_new_balance() {
    let (_fake, h) = start(&[&[A, B]]);
    h.set_volume(A, 80).unwrap();
    h.set_volume(B, 0).unwrap();
    h.set_group_volume(A, 0).unwrap();
    h.leave(B, A).unwrap();
    h.join(B, A).unwrap();
    h.set_group_volume(A, 50).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (50, 50));
}

#[test]
fn a_volume_read_in_between_is_taken_into_account() {
    let (fake, h) = start(&[&[A, B]]);
    h.set_volume(B, 60).unwrap();
    h.set_group_volume(A, 0).unwrap();
    // Someone turns B up and back down, and only the first is seen.
    fake.state().volumes.insert(B.into(), 10);
    assert_eq!(h.group_volume(A).unwrap(), 5);
    fake.state().volumes.insert(B.into(), 0);
    h.set_group_volume(A, 40).unwrap();
    assert_eq!((h.volume(A).unwrap(), h.volume(B).unwrap()), (40, 40));
}

#[test]
fn the_question_stays_open_if_the_coordinator_does_not_answer() {
    let (fake, h) = start(&[&[A], &[B]]);
    {
        let mut state = fake.state();
        state.uris.insert(B.into(), URL.into());
        state.stopped.push(B.into());
        state.away.push(A.into());
    }
    let players = [A.to_owned(), B.to_owned()];
    let followed = h.follow(A, &players, Duration::ZERO, |uri| uri == URL);
    assert!(matches!(followed, Err(Error::Unreachable { .. })));
}

/// A client that never connects.
struct Unplugged;

impl Http for Unplugged {
    fn send(&self, request: &Request<'_>) -> Result<Response, Failure> {
        assert!(request.body.unwrap().contains("GetZoneGroupState"));
        Err(Failure {
            reason: format!("no cable to {}", request.url.path()),
            sent: false,
        })
    }
}

#[test]
fn requests_go_through_the_client_given() {
    let answer = Household::at_with("192.0.2.1", Arc::new(Unplugged));
    let Err(Error::Unreachable { host, reason, sent }) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!((host.as_str(), sent), ("192.0.2.1", false));
    assert_eq!(reason, "no cable to /ZoneGroupTopology/Control");
}

#[test]
fn a_request_nobody_took_was_not_sent() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", closed.local_addr().unwrap());
    drop(closed);
    assert!(matches!(
        Household::at(&url),
        Err(Error::Unreachable { sent: false, .. })
    ));
}

#[test]
fn the_player_that_answered_last_is_asked_first() {
    let (fake, h) = start(&[&[A], &[B]]);
    fake.state().away.push(A.into());
    h.refresh().unwrap();
    let asked = fake.state().asked.len();
    h.refresh().unwrap();
    assert_eq!(fake.state().asked[asked..], [B]);
}
