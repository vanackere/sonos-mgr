use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use url::Url;

use crate::player::DESCRIPTION;
use crate::soap::{self, Service};
use crate::{Error, Group, Http, Player, Room, parse_groups};

/// Time to wait for the household to report a change. A player acknowledges
/// the command first.
const CONFIRMED: Duration = Duration::from_secs(8);

/// How long to look for the music once a player has left the group.
const SPLIT: Duration = Duration::from_secs(1);

/// Time to keep asking new coordinators that do not answer.
const TAKEN_OVER: Duration = Duration::from_secs(10);

const ASK_AGAIN: Duration = Duration::from_millis(300);

/// Time allowed to read one room's volume. A packet lost on Wi-Fi is sent
/// again after a second.
const READ: Duration = Duration::from_millis(2500);

const INSTANCE: (&str, &str) = ("InstanceID", "0");
const MASTER: (&str, &str) = ("Channel", "Master");

/// Where the music went after someone else changed a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Followed {
    /// The music is with the previous coordinator, or was not found. Holds its
    /// current group.
    Stayed(Group),
    /// This group has it. Send commands to its coordinator.
    Moved(Group),
}

/// The client to reach the players through.
struct Client(Arc<dyn Http>);

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Http")
    }
}

/// The players of one Sonos system and how they are grouped.
///
/// Groups change in the Sonos app too. Call [`refresh`](Self::refresh) to
/// read them again, on a `ZoneGroupTopology` event for example. Every method
/// can be called from several threads.
#[derive(Debug)]
pub struct Household {
    http: Client,
    /// Sequence number for topology requests. Replies can arrive out of order.
    questions: AtomicU64,
    known: Mutex<Known>,
    /// Serializes changes to the groups, and those of a group's volume, which
    /// need its coordinator to stay the same.
    changing: Mutex<()>,
    /// The balance each group is kept at, by coordinator. Locked for a whole
    /// volume change. Taken after `changing` and before `known`.
    balances: Mutex<HashMap<String, Balance>>,
}

#[derive(Debug, Default)]
struct Known {
    asked: u64,
    groups: Vec<Group>,
    /// The address that answered last. A player switched off is listed for a
    /// while and makes its asker wait.
    answered: Option<Url>,
    /// Coordinators whose group has had other rooms since its balance was
    /// last looked up.
    regrouped: HashSet<String>,
}

/// The volume of each room of a group, by player ID.
type Levels = BTreeMap<String, u8>;

/// How loud the rooms of a group are next to each other.
#[derive(Debug)]
struct Balance {
    /// The volumes that set the balance. Rounding, silence and rooms at 100
    /// lose it, so each volume is worked out from these.
    from: Levels,
    /// The volumes last read or set for the whole group. Others mean that
    /// someone changed them.
    left: Levels,
    /// The volumes rooms may have taken, though setting them failed.
    doubt: Levels,
}

impl Balance {
    fn new(now: Levels) -> Self {
        Self {
            from: now.clone(),
            left: now,
            doubt: Levels::new(),
        }
    }

    /// Note the volumes read. Start over from them unless they are those last
    /// set, or one in doubt. A room that did not answer is taken to be where it
    /// was.
    fn observe(&mut self, now: Levels) {
        let expected = now.iter().all(|(room, v)| {
            self.left.get(room).is_none_or(|left| left == v) || self.doubt.get(room) == Some(v)
        });
        if !expected {
            *self = Self::new(now);
            return;
        }
        for room in now.keys() {
            self.doubt.remove(room);
        }
        let known = self.left.clone();
        self.left.extend(now);
        // A room heard for the first time takes its place next to the others,
        // at their volumes of now. One silent for now counts for its share.
        if self.left.len() > known.len() {
            let loud = |room: &&String| self.left[*room] > 0;
            let sum = |levels: &Levels| -> f64 {
                known
                    .keys()
                    .filter(loud)
                    .map(|r| f64::from(levels[r]))
                    .sum()
            };
            let (before, after) = (sum(&self.from), sum(&self.left));
            let scale = if before > 0.0 { after / before } else { 1.0 };
            let mut from = self.left.clone();
            for room in known.keys().filter(|r| self.left[*r] == 0) {
                let share = (f64::from(self.from[room]) * scale).round();
                from.insert(room.clone(), share.min(100.0) as u8);
            }
            self.from = from;
        }
    }

    /// The volumes that bring the rooms in `now` to `volume` at their balance.
    fn share(&self, now: &Levels, volume: u8) -> Levels {
        let mut from = self.from.clone();
        from.retain(|room, _| now.contains_key(room));
        let silenced = |levels: &Levels| levels.values().all(|v| *v == 0);
        // Rooms silent next to one that does not answer stay so.
        if silenced(&from) && !silenced(&self.from) {
            return from;
        }
        balanced(&from, volume)
    }
}

/// The volumes at the balance of `from` that average `volume`, or less if a
/// room would go above 100. Only a `volume` of 0 silences a room.
fn balanced(from: &Levels, volume: u8) -> Levels {
    let sum: u32 = from.values().map(|v| u32::from(*v)).sum();
    if sum == 0 || volume == 0 {
        return from.keys().map(|room| (room.clone(), volume)).collect();
    }
    let scale = f64::from(volume) * from.len() as f64 / f64::from(sum);
    let exact = |room: &str| (f64::from(from[room]) * scale).min(100.0);
    let mut levels: Levels = from
        .iter()
        .map(|(room, v)| (room.clone(), (exact(room) as u8).max(u8::from(*v > 0))))
        .collect();
    // Rounding each room on its own would miss the average asked for. Make up
    // for it one step at a time, where it brings a room closest to its share.
    let total = from.keys().map(|room| exact(room)).sum::<f64>().round() as u32;
    loop {
        let now: u32 = levels.values().map(|v| u32::from(*v)).sum();
        let off = |room: &str, level: u8| exact(room) - f64::from(level);
        let rooms = levels.iter_mut().filter(|(room, _)| from[*room] > 0);
        match now.cmp(&total) {
            Ordering::Equal => return levels,
            Ordering::Less => {
                let room = rooms
                    .filter(|(_, v)| **v < 100)
                    .rev()
                    .max_by(|a, b| off(a.0, *a.1).total_cmp(&off(b.0, *b.1)));
                let Some((_, level)) = room else {
                    return levels;
                };
                *level += 1;
            }
            Ordering::Greater => {
                let room = rooms
                    .filter(|(_, v)| **v > 1)
                    .min_by(|a, b| off(a.0, *a.1).total_cmp(&off(b.0, *b.1)));
                let Some((_, level)) = room else {
                    return levels;
                };
                *level -= 1;
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Household {
    /// Connect to a household using a player's address (`192.168.1.20`) or
    /// device description URL.
    #[cfg(feature = "ureq")]
    pub fn at(player: &str) -> Result<Self, Error> {
        Self::at_with(player, crate::http::default_client())
    }

    /// Like `at`, through another HTTP client.
    pub fn at_with(player: &str, http: Arc<dyn Http>) -> Result<Self, Error> {
        let url = if player.contains("://") {
            Url::parse(player)
        } else {
            Url::parse(&format!("http://{player}:1400/xml/device_description.xml"))
        }
        .map_err(|e| Error::Malformed {
            what: "player address",
            reason: e.to_string(),
        })?;
        let household = Self::new(http);
        let (asked, groups) = household.ask_at(&url, None)?;
        household.remember(asked, &groups);
        Ok(household)
    }

    fn new(http: Arc<dyn Http>) -> Self {
        Self {
            http: Client(http),
            questions: AtomicU64::new(0),
            known: Mutex::default(),
            changing: Mutex::default(),
            balances: Mutex::default(),
        }
    }

    /// The groups, as last read.
    pub fn groups(&self) -> Vec<Group> {
        lock(&self.known).groups.clone()
    }

    /// The rooms, as last read, sorted by name.
    pub fn rooms(&self) -> Vec<Room> {
        let mut rooms: Vec<Room> = self.groups().into_iter().flat_map(|g| g.rooms).collect();
        rooms.sort_by_key(|r| r.name.to_lowercase());
        rooms
    }

    /// The room with this name, ignoring case, or with this player ID.
    pub fn room(&self, name: &str) -> Result<Room, Error> {
        let rooms = self.rooms();
        rooms
            .iter()
            .find(|r| r.player == name)
            .or_else(|| {
                rooms
                    .iter()
                    .find(|r| r.name.to_lowercase() == name.to_lowercase())
            })
            .cloned()
            .ok_or_else(|| Error::UnknownRoom(name.to_owned()))
    }

    /// The group `player` is in, as last read.
    pub fn group_of(&self, player: &str) -> Result<Group, Error> {
        find(&lock(&self.known).groups, player).cloned()
    }

    /// Read the groups again. Return whether they changed.
    pub fn refresh(&self) -> Result<bool, Error> {
        let (asked, groups) = self.ask(None, None)?;
        Ok(self.remember(asked, &groups))
    }

    /// Read the player's model and Sonos generation.
    pub fn player(&self, player: &str) -> Result<Player, Error> {
        let room = self.room(player)?;
        let doc = soap::get(&*self.http.0, &room.location, DESCRIPTION)?;
        Player::parse(&doc, &room.location)
    }

    /// Add `room` to the group containing `with`. Both are player IDs. Return
    /// the resulting group.
    ///
    /// If `room` leads another group, the remaining rooms keep playing. `room`
    /// follows its new coordinator.
    ///
    /// After an error, here as in [`leave`](Self::leave) and
    /// [`keep_only`](Self::keep_only), part of the change may have been made.
    /// Call [`refresh`](Self::refresh) to see.
    pub fn join(&self, room: &str, with: &str) -> Result<Group, Error> {
        let _one = lock(&self.changing);
        let mut groups = self.ask_now(with, None)?;
        if find(&groups, with)?.has(room) {
            return find(&groups, with).cloned();
        }
        let from = find(&groups, room)?;
        // A Boost plays nothing to join.
        if find(&groups, with)?.rooms.is_empty() {
            return Err(Error::UnknownRoom(with.to_owned()));
        }
        if from.rooms.len() > 1 {
            self.stand_alone(heard(from, room)?)?;
            // A room still following another refuses the next command.
            groups = self.settled(room, |now| stands_alone(now, room))?;
        }
        let joining = heard(find(&groups, room)?, room)?;
        let group = find(&groups, with)?;
        let leader = format!("x-rincon:{}", group.coordinator);
        self.transport(
            &joining.location,
            "SetAVTransportURI",
            &[("CurrentURI", &leader), ("CurrentURIMetaData", "")],
        )?;
        log::info!("{} joins {}", joining.name, group.name());
        let now = self.settled(with, |now| find(now, with).is_ok_and(|g| g.has(room)))?;
        find(&now, with).cloned()
    }

    /// Remove `room` from the group `coordinator` leads. Both are player IDs.
    /// Return the remaining group, right away if `room` is in another already.
    ///
    /// The room falls silent. If it was the coordinator, another room takes
    /// over and keeps playing the same URL: compare
    /// [`coordinator`](Group::coordinator) with the one before.
    ///
    /// The coordinator says which group is meant: if someone moved `room` to
    /// another one meanwhile, that one is left alone.
    pub fn leave(&self, room: &str, coordinator: &str) -> Result<Group, Error> {
        let _one = lock(&self.changing);
        let groups = self.ask_now(room, None)?;
        let group = led_by(&groups, coordinator)?;
        if !group.has(room) {
            find(&groups, room)?;
            return Ok(group.clone());
        }
        let leaving = heard(group, room)?;
        let others: Vec<&Room> = group.rooms.iter().filter(|r| r.player != room).collect();
        let Some(first) = others.first() else {
            return Err(Error::OnlyRoom(leaving.name.clone()));
        };
        self.stand_alone(leaving)?;
        log::info!("{} leaves {}", leaving.name, group.name());
        let now = self.settled(&first.player, |now| stands_alone(now, room))?;
        if group.coordinator != room {
            return find(&now, &group.coordinator)
                .ok()
                .filter(|g| g.coordinator == group.coordinator)
                .cloned()
                .ok_or(Error::Unconfirmed);
        }
        // Someone else may have split the others up meanwhile. The groups
        // alone do not tell which part has the music.
        let mut left = now
            .into_iter()
            .filter(|g| others.iter().any(|r| g.has(&r.player)));
        match (left.next(), left.next()) {
            (Some(only), None) if others.iter().any(|r| r.player == only.coordinator) => Ok(only),
            _ => Err(Error::Unconfirmed),
        }
    }

    /// Keep only `room` in the group `coordinator` leads. Both are player IDs.
    /// Return the group containing only `room`.
    ///
    /// If `room` is not the coordinator, the coordinator goes last and hands the group
    /// over to `room`, which plays on from the same URL.
    pub fn keep_only(&self, room: &str, coordinator: &str) -> Result<Group, Error> {
        let _one = lock(&self.changing);
        let mut groups = self.ask_now(room, None)?;
        let group = led_by(&groups, coordinator)?;
        heard(group, room)?;
        let follow: Vec<Room> = group
            .rooms
            .iter()
            .filter(|r| r.player != room && r.player != group.coordinator)
            .cloned()
            .collect();
        for other in &follow {
            // Someone else may have moved it to another group meanwhile.
            groups = self.ask_now(room, None)?;
            let group = find(&groups, room)?;
            if group.coordinator != coordinator {
                return Err(Error::Unconfirmed);
            }
            if group.has(&other.player) {
                self.stand_alone(other)?;
            }
        }
        if !follow.is_empty() {
            groups = self.settled(room, |now| {
                find(now, room).is_ok_and(|g| !follow.iter().any(|r| g.has(&r.player)))
            })?;
        }
        let group = find(&groups, room)?;
        if group.coordinator != room {
            // Someone else moved the room. Leave that group alone.
            if group.coordinator != coordinator {
                return Err(Error::Unconfirmed);
            }
            self.transport(
                &group.location,
                "DelegateGroupCoordinationTo",
                &[("NewCoordinator", room), ("RejoinGroup", "0")],
            )?;
        }
        let now = self.settled(room, |now| stands_alone(now, room))?;
        find(&now, room).cloned()
    }

    /// Find the music after a group changed outside this program.
    ///
    /// Pass the previous coordinator's ID and the group's previous player IDs.
    /// `ours` identifies URLs supplied by your application.
    ///
    /// When the coordinator leaves, another player continues playing the same
    /// URL. The old coordinator may report a stop before the household reports
    /// the change, so call this before acting on an unexpected stop. `wait` is
    /// how long to keep looking before [`Stayed`](Followed::Stayed) is the
    /// answer: zero after a topology event, a second or two after a stop. Once
    /// a player has left, the search goes on for a second at least, as a new
    /// coordinator takes a moment to tell what it plays. If one does not
    /// answer, it takes ten in all.
    ///
    /// The first other coordinator playing the URL or paused on it is the
    /// answer. Once `wait` is over, one that only has it loaded will do,
    /// unless the previous coordinator is playing it or paused on it. An error
    /// leaves the question open.
    pub fn follow(
        &self,
        coordinator: &str,
        players: &[String],
        wait: Duration,
        ours: impl Fn(&str) -> bool,
    ) -> Result<Followed, Error> {
        let started = Instant::now();
        // The checks below end the search. This one cuts short players that do
        // not answer.
        let mut split: Option<Duration> = None;
        let until = started.checked_add(wait.max(TAKEN_OVER).saturating_add(CONFIRMED));
        loop {
            let groups = self.ask_now(coordinator, until)?;
            let elsewhere = groups
                .iter()
                .filter(|g| g.coordinator != coordinator && players.iter().any(|p| g.has(p)));
            let mut loaded = None;
            let mut unanswered = None;

            for group in elsewhere {
                split.get_or_insert_with(|| started.elapsed());
                match self.on(&group.location, &ours, until) {
                    Ok(Some(true)) => {
                        log::info!("{} plays on", group.name());
                        return Ok(Followed::Moved(group.clone()));
                    }
                    Ok(Some(false)) => loaded = Some(group),
                    Ok(None) => {}
                    Err(e) => unanswered = Some(e),
                }
            }
            let mut wait = split.map_or(wait, |at| wait.max(at + SPLIT));
            if unanswered.is_some() {
                wait = wait.max(TAKEN_OVER);
            }
            let left = wait.saturating_sub(started.elapsed());
            if !left.is_zero() {
                thread::sleep(left.min(ASK_AGAIN));
                continue;
            }
            let own = find(&groups, coordinator);
            if let Some(group) = loaded {
                return Ok(match own {
                    Ok(own) if self.on(&own.location, &ours, until)? == Some(true) => {
                        Followed::Stayed(own.clone())
                    }
                    _ => Followed::Moved(group.clone()),
                });
            }
            return match unanswered {
                Some(e) => Err(e),
                None => own.cloned().map(Followed::Stayed),
            };
        }
    }

    /// Read the volume of `room` (a player ID), from 0 to 100.
    pub fn volume(&self, room: &str) -> Result<u8, Error> {
        self.level(&self.room(room)?.location, None)
    }

    /// Set the volume of `room` (a player ID) alone. Values above 100 are
    /// capped at 100.
    pub fn set_volume(&self, room: &str, volume: u8) -> Result<(), Error> {
        let room = self.room(room)?;
        let volume = volume.min(100);
        let mut balances = lock(&self.balances);
        let set = self.set_level(&room.location, volume);
        let group = self.group_of(&room.player).map(|g| g.coordinator);
        // Setting a room starts its group's balance over. If the answer is
        // lost, the volumes read next tell, unless this one was expected.
        balances.retain(|led_by, b| match (&set, b.left.get(&room.player)) {
            (Ok(()), None) => group.as_ref() != Ok(led_by),
            (Err(_), None) => true,
            (Ok(()), _) => false,
            (Err(e), Some(left)) => {
                e.changed_nothing()
                    || (*left != volume && b.doubt.get(&room.player) != Some(&volume))
            }
        });
        set
    }

    /// Read the volume of the group containing `player`, the average of its
    /// rooms that answer.
    pub fn group_volume(&self, player: &str) -> Result<u8, Error> {
        let _same = lock(&self.changing);
        let groups = self.ask_now(player, None)?;
        let group = find(&groups, player)?;
        let mut balances = self.balances();
        let levels = self.levels(group)?;
        if let Some(balance) = balances.get_mut(&group.coordinator) {
            balance.observe(levels.clone());
        }
        let sum: usize = levels.values().map(|v| usize::from(*v)).sum();
        Ok((sum as f32 / levels.len().max(1) as f32).round() as u8)
    }

    /// Set the volume of the group `coordinator` (a player ID) leads. Values
    /// above 100 are capped at 100.
    ///
    /// The rooms keep their balance, through silence and back too, until
    /// the volume of one of them is set here or changes elsewhere, or the
    /// group changes. This `Household` remembers it. A room that does not
    /// answer is left out, unless none does. After an error, some rooms may have changed. Call
    /// this again to finish.
    pub fn set_group_volume(&self, coordinator: &str, volume: u8) -> Result<(), Error> {
        let _same = lock(&self.changing);
        let groups = self.ask_now(coordinator, None)?;
        let group = led_by(&groups, coordinator)?;
        let mut balances = self.balances();
        // Sonos has an action for this, but it leaves out a room that has
        // just joined, so set each room.
        let now = self.levels(group)?;
        if now.len() < group.rooms.len() {
            // Waiting for a room left time to move the others.
            let again = self.ask_now(coordinator, None)?;
            if led_by(&again, coordinator)?.rooms != group.rooms {
                return Err(Error::Unconfirmed);
            }
        }
        let balance = balances
            .entry(group.coordinator.clone())
            .and_modify(|b| b.observe(now.clone()))
            .or_insert_with(|| Balance::new(now.clone()));
        let wanted = balance.share(&now, volume.min(100));
        for room in &group.rooms {
            let Some(&level) = wanted.get(&room.player) else {
                continue;
            };
            if balance.left[&room.player] != level {
                // The room may take it though its answer is lost.
                balance.doubt.insert(room.player.clone(), level);
                let set = self.set_level(&room.location, level);
                if set.as_ref().map_or_else(Error::changed_nothing, |()| true) {
                    balance.doubt.remove(&room.player);
                }
                set?;
                balance.left.insert(room.player.clone(), level);
            }
        }
        Ok(())
    }

    /// The balances of the groups that have kept their rooms.
    fn balances(&self) -> MutexGuard<'_, HashMap<String, Balance>> {
        let mut balances = lock(&self.balances);
        for coordinator in lock(&self.known).regrouped.drain() {
            balances.remove(&coordinator);
        }
        balances
    }

    /// The volumes of the rooms that answer, at least one.
    fn levels(&self, group: &Group) -> Result<Levels, Error> {
        let mut levels = Levels::new();
        let mut failed = Error::UnknownRoom(group.coordinator.clone());
        for room in &group.rooms {
            match self.level(&room.location, Some(Instant::now() + READ)) {
                Ok(level) => {
                    levels.insert(room.player.clone(), level);
                }
                Err(e @ Error::Unreachable { .. }) => {
                    log::info!("no volume from {}: {e}", room.name);
                    failed = e;
                }
                Err(e) => return Err(e),
            }
        }
        if levels.is_empty() {
            Err(failed)
        } else {
            Ok(levels)
        }
    }

    fn set_level(&self, at: &Url, volume: u8) -> Result<(), Error> {
        soap::call(
            &*self.http.0,
            None,
            at,
            Service::Volume,
            "SetVolume",
            &[INSTANCE, MASTER, ("DesiredVolume", &volume.to_string())],
            None,
        )
        .map(drop)
    }

    fn level(&self, at: &Url, by: Option<Instant>) -> Result<u8, Error> {
        let volume = soap::call(
            &*self.http.0,
            by,
            at,
            Service::Volume,
            "GetVolume",
            &[INSTANCE, MASTER],
            Some("CurrentVolume"),
        )?;
        parse_volume("GetVolume", &volume)
    }

    fn transport(
        &self,
        at: &Url,
        action: &'static str,
        args: &[(&str, &str)],
    ) -> Result<(), Error> {
        let args: Vec<(&str, &str)> = std::iter::once(INSTANCE)
            .chain(args.iter().copied())
            .collect();
        soap::call(
            &*self.http.0,
            None,
            at,
            Service::Transport,
            action,
            &args,
            None,
        )
        .map(drop)
    }

    fn stand_alone(&self, room: &Room) -> Result<(), Error> {
        self.transport(&room.location, "BecomeCoordinatorOfStandaloneGroup", &[])
    }

    /// Whether the player at `at` plays one of `ours` or is paused on it.
    /// `None` if it is on something else.
    fn on(
        &self,
        at: &Url,
        ours: impl Fn(&str) -> bool,
        by: Option<Instant>,
    ) -> Result<Option<bool>, Error> {
        let ask = |action, wanted| {
            let service = Service::Transport;
            soap::call(
                &*self.http.0,
                by,
                at,
                service,
                action,
                &[INSTANCE],
                Some(wanted),
            )
        };
        if !ours(&ask("GetPositionInfo", "TrackURI")?) {
            return Ok(None);
        }
        let state = ask("GetTransportInfo", "CurrentTransportState")?;
        Ok(Some(matches!(
            state.as_str(),
            "PLAYING" | "PAUSED_PLAYBACK"
        )))
    }

    /// Wait until the household reports groups that are `done`, and return
    /// them. `player` is asked first.
    fn settled(&self, player: &str, done: impl Fn(&[Group]) -> bool) -> Result<Vec<Group>, Error> {
        let deadline = Instant::now() + CONFIRMED;
        loop {
            // A player may not answer while it changes groups.
            if let Ok(groups) = self.ask_now(player, Some(deadline))
                && done(&groups)
            {
                return Ok(groups);
            }
            if Instant::now() >= deadline {
                return Err(Error::Unconfirmed);
            }
            thread::sleep(ASK_AGAIN);
        }
    }

    /// Ask for the groups, `player` first, and return the latest known.
    fn ask_now(&self, player: &str, by: Option<Instant>) -> Result<Vec<Group>, Error> {
        let (asked, groups) = self.ask(Some(player), by)?;
        self.remember(asked, &groups);
        Ok(self.groups())
    }

    /// Ask the players in turn until one answers, `first` before the others.
    fn ask(&self, first: Option<&str>, by: Option<Instant>) -> Result<(u64, Vec<Group>), Error> {
        let (groups, answered) = {
            let known = lock(&self.known);
            (known.groups.clone(), known.answered.clone())
        };
        let rooms = groups.iter().flat_map(|g| &g.rooms);
        // A Boost has no room and answers all the same.
        let hidden = groups.iter().filter(|g| g.rooms.is_empty());
        let mut players: Vec<(&str, &Url)> = rooms
            .map(|r| (r.player.as_str(), &r.location))
            .chain(hidden.map(|g| (g.coordinator.as_str(), &g.location)))
            .collect();
        players.sort_by_key(|(id, at)| (Some(*id) != first, answered.as_ref() != Some(*at)));
        let mut last = Error::UnknownRoom(first.unwrap_or_default().to_owned());
        for (_, player) in players {
            match self.ask_at(player, by) {
                Ok(answer) => return Ok(answer),
                Err(e) => {
                    log::debug!("no groups from {player}: {e}");
                    last = e;
                }
            }
        }
        Err(last)
    }

    fn ask_at(&self, player: &Url, by: Option<Instant>) -> Result<(u64, Vec<Group>), Error> {
        let asked = self.questions.fetch_add(1, Relaxed) + 1;
        let state = soap::call(
            &*self.http.0,
            by,
            player,
            Service::Topology,
            "GetZoneGroupState",
            &[],
            Some("ZoneGroupState"),
        )?;
        let groups = parse_groups(&state)?;
        lock(&self.known).answered = Some(player.clone());
        Ok((asked, groups))
    }

    /// Keep `groups` unless a later question has been answered. Return
    /// whether they changed.
    fn remember(&self, asked: u64, groups: &[Group]) -> bool {
        let mut known = lock(&self.known);
        if asked < known.asked {
            return false;
        }
        known.asked = asked;
        if known.groups == groups {
            return false;
        }
        let rooms =
            |g: &Group| -> BTreeSet<String> { g.rooms.iter().map(|r| r.player.clone()).collect() };
        let changed: Vec<String> = known
            .groups
            .iter()
            .filter(|old| {
                !groups
                    .iter()
                    .any(|g| g.coordinator == old.coordinator && rooms(g) == rooms(old))
            })
            .map(|old| old.coordinator.clone())
            .collect();
        known.regrouped.extend(changed);
        known.groups = groups.to_vec();
        true
    }
}

fn find<'a>(groups: &'a [Group], player: &str) -> Result<&'a Group, Error> {
    groups
        .iter()
        .find(|g| g.has(player))
        .ok_or_else(|| Error::UnknownRoom(player.to_owned()))
}

/// The group `coordinator` leads.
fn led_by<'a>(groups: &'a [Group], coordinator: &str) -> Result<&'a Group, Error> {
    find(groups, coordinator)
        .ok()
        .filter(|g| g.coordinator == coordinator)
        .ok_or_else(|| Error::NotLeading(coordinator.to_owned()))
}

/// The room of `player`, unless Sonos hides that player.
fn heard<'a>(group: &'a Group, player: &str) -> Result<&'a Room, Error> {
    group
        .rooms
        .iter()
        .find(|r| r.player == player)
        .ok_or_else(|| Error::UnknownRoom(player.to_owned()))
}

/// Whether the group of `player` has no other room, and so no one to follow.
fn stands_alone(groups: &[Group], player: &str) -> bool {
    find(groups, player).is_ok_and(|g| {
        g.coordinator == player && matches!(g.rooms.as_slice(), [only] if only.player == player)
    })
}

fn parse_volume(what: &'static str, volume: &str) -> Result<u8, Error> {
    volume
        .parse()
        .ok()
        .filter(|v| *v <= 100)
        .ok_or_else(|| Error::Malformed {
            what,
            reason: format!("volume {volume:?}"),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nobody;

    impl Http for Nobody {
        fn send(&self, _: &crate::Request<'_>) -> Result<crate::Response, crate::Failure> {
            unreachable!("nothing is sent")
        }
    }

    #[test]
    fn a_late_answer_does_not_replace_a_newer_one() {
        let groups = |coordinator: &str| {
            parse_groups(&format!(
                r#"<ZoneGroups><ZoneGroup Coordinator="{coordinator}"><ZoneGroupMember
                UUID="{coordinator}" Location="http://192.0.2.1:1400/" ZoneName="Den"/>
                </ZoneGroup></ZoneGroups>"#
            ))
            .unwrap()
        };
        let household = Household::new(Arc::new(Nobody));
        assert!(household.remember(2, &groups("NEW")));
        assert!(!household.remember(1, &groups("OLD")));
        assert_eq!(household.groups()[0].coordinator, "NEW");
        assert!(!household.remember(3, &groups("NEW")), "nothing changed");
    }

    #[test]
    fn a_volume_is_shared_out_at_the_rooms_balance() {
        let levels = |v: &[u8]| -> Levels {
            let rooms = ["A", "B", "C"].map(str::to_owned);
            rooms.into_iter().zip(v.iter().copied()).collect()
        };
        for (from, volume, shared) in [
            (&[22, 8][..], 10, &[15, 5][..]),
            (&[20, 60], 0, &[0, 0]),
            (&[0, 0], 30, &[30, 30]),
            (&[20, 60], 100, &[50, 100]),
            (&[0, 60], 20, &[0, 40]),
            (&[10, 10, 10], 100, &[100, 100, 100]),
            // The first room's share is 0.54, but it stays on.
            (&[1, 3, 57], 11, &[1, 1, 31]),
        ] {
            assert_eq!(balanced(&levels(from), volume), levels(shared), "{from:?}");
        }
        // The average is the one asked for unless a room would go above
        // 100, and no room goes on or off.
        for (a, b, c) in (0..=100)
            .step_by(4)
            .flat_map(|a| (0..=100).step_by(9).map(move |b| (a, b)))
            .flat_map(|(a, b)| [1, 2, 15, 57, 100].map(|c| (a, b, c)))
        {
            let from = levels(&[a, b, c]);
            let (sum, top) = (u32::from(a) + u32::from(b) + u32::from(c), a.max(b).max(c));
            for volume in 1..=100 {
                let shared = balanced(&from, volume);
                let on = shared.iter().all(|(room, v)| (*v > 0) == (from[room] > 0));
                assert!(on, "{from:?} at {volume}: {shared:?}");
                if 3 * u32::from(volume) * u32::from(top) <= 100 * sum {
                    let total: u32 = shared.values().map(|v| u32::from(*v)).sum();
                    assert_eq!(total, 3 * u32::from(volume), "{from:?} at {volume}");
                }
            }
        }
    }
}
