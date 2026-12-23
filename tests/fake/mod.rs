//! Sonos players on the loopback interface that regroup as they are told.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

type Change = Box<dyn FnOnce(&mut State) + Send>;

pub struct State {
    ports: Vec<(String, u16)>,
    /// Player IDs, each group's coordinator first.
    pub groups: Vec<Vec<String>>,
    pub volumes: HashMap<String, u8>,
    pub uris: HashMap<String, String>,
    /// What someone else does once the next room has left its group.
    pub meanwhile: Option<Change>,
    /// A player and the action whose answers it does not send.
    pub mute: Option<(String, String)>,
    /// A player and the action it refuses.
    pub refusing: Option<(String, String)>,
    /// Players with a URL loaded that do not play it.
    pub stopped: Vec<String>,
    /// Actions answered with a fault and HTTP status 200.
    pub faulty: Vec<String>,
    /// Players that drop every connection.
    pub away: Vec<String>,
    /// How many more topology requests are answered with the groups as they
    /// were before the last change.
    pub late: usize,
    /// Set to have each change reported late by that many requests.
    pub lag: usize,
    reported: Vec<Vec<String>>,
    /// Players that were connected to.
    pub asked: Vec<String>,
    /// What each player was told, reads left out.
    pub told: Vec<(String, String)>,
}

pub struct Fake(Arc<Mutex<State>>);

impl Fake {
    pub fn start(groups: &[&[&str]]) -> Self {
        let state = Arc::new(Mutex::new(State {
            ports: Vec::new(),
            groups: groups
                .iter()
                .map(|g| g.iter().map(|p| (*p).to_owned()).collect())
                .collect(),
            volumes: HashMap::new(),
            uris: HashMap::new(),
            meanwhile: None,
            mute: None,
            refusing: None,
            stopped: Vec::new(),
            faulty: Vec::new(),
            away: Vec::new(),
            late: 0,
            lag: 0,
            reported: Vec::new(),
            asked: Vec::new(),
            told: Vec::new(),
        }));
        for player in groups.iter().copied().flatten() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            {
                let mut state = state.lock().unwrap();
                state.ports.push(((*player).to_owned(), port));
                state.volumes.insert((*player).to_owned(), 20);
            }
            let (state, player) = (state.clone(), (*player).to_owned());
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    state.lock().unwrap().asked.push(player.clone());
                    if !state.lock().unwrap().away.contains(&player) {
                        let _ = serve(stream, &player, &state);
                    }
                }
            });
        }
        Self(state)
    }

    pub fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    pub fn location(&self, player: &str) -> String {
        self.state().location(player)
    }

    pub fn told(&self, action: &str) -> Vec<String> {
        let state = self.state();
        let told = state.told.iter().filter(|(_, a)| a == action);
        told.map(|(player, _)| player.clone()).collect()
    }
}

impl State {
    fn location(&self, player: &str) -> String {
        let (_, port) = self.ports.iter().find(|(p, _)| p == player).unwrap();
        format!("http://127.0.0.1:{port}/xml/device_description.xml")
    }

    /// Take `player` out of its group. The next one leads and plays on.
    pub fn take_out(&mut self, player: &str) {
        self.changes();
        let at = self
            .groups
            .iter()
            .position(|g| g.contains(&player.to_owned()));
        let group = &mut self.groups[at.unwrap()];
        if group.len() == 1 {
            return;
        }
        let led = group[0] == player;
        group.retain(|p| p != player);
        let next = group[0].clone();
        if led && let Some(uri) = self.uris.remove(player) {
            self.uris.insert(next, uri);
        }
        self.groups.push(vec![player.to_owned()]);
    }

    /// Move `player` to the group `leader` leads.
    pub fn regroup(&mut self, player: &str, leader: &str) {
        self.take_out(player);
        self.groups.retain(|g| *g != [player]);
        let group = self.groups.iter_mut().find(|g| g[0] == leader);
        group.unwrap().push(player.to_owned());
    }

    fn changes(&mut self) {
        self.reported = self.groups.clone();
        self.late = self.lag;
    }

    fn answer(&mut self, player: &str, action: &str, body: &str) -> Result<String, u32> {
        if self.refusing == Some((player.to_owned(), action.to_owned())) {
            return Err(501);
        }
        let arg = |name: &str| {
            let (_, rest) = body.split_once(&format!("<{name}>"))?;
            Some(rest.split_once("</")?.0.to_owned())
        };
        if !action.starts_with("Get") {
            self.told.push((player.to_owned(), action.to_owned()));
        }
        let group = self.groups.iter().find(|g| g.contains(&player.to_owned()));
        let group = group.unwrap().clone();
        let leads = group[0] == player;
        Ok(match action {
            "GetZoneGroupState" => {
                let told = if self.late > 0 {
                    self.late -= 1;
                    &self.reported
                } else {
                    &self.groups
                };
                let groups: String = told
                    .iter()
                    .map(|g| {
                        let members: String = g
                            .iter()
                            .map(|p| {
                                format!(
                                    r#"<ZoneGroupMember UUID="{p}" Location="{}" ZoneName="{}"/>"#,
                                    self.location(p),
                                    p.trim_start_matches("RINCON_")
                                )
                            })
                            .collect();
                        format!(r#"<ZoneGroup Coordinator="{}">{members}</ZoneGroup>"#, g[0])
                    })
                    .collect();
                let state =
                    format!("<ZoneGroupState><ZoneGroups>{groups}</ZoneGroups></ZoneGroupState>");
                let state = state.replace('<', "&lt;").replace('>', "&gt;");
                format!("<ZoneGroupState>{state}</ZoneGroupState>")
            }
            "GetPositionInfo" => {
                let uri = self.uris.get(player).cloned().unwrap_or_default();
                format!("<Track>1</Track><TrackURI>{uri}</TrackURI>")
            }
            "GetTransportInfo" => {
                let stopped = self.stopped.contains(&player.to_owned());
                let state = if stopped { "STOPPED" } else { "PLAYING" };
                format!("<CurrentTransportState>{state}</CurrentTransportState>")
            }
            "BecomeCoordinatorOfStandaloneGroup" => {
                self.take_out(player);
                if let Some(change) = self.meanwhile.take() {
                    change(self);
                }
                String::new()
            }
            // Another change is still under way.
            "DelegateGroupCoordinationTo" if !leads || self.late > 0 => return Err(800),
            "DelegateGroupCoordinationTo" => {
                let next = arg("NewCoordinator").unwrap();
                let held = self.groups.iter_mut().find(|g| **g == group).unwrap();
                held.sort_by_key(|p| (*p != player, *p != next));
                self.take_out(player);
                String::new()
            }
            // The room still follows another until the change is reported.
            "SetAVTransportURI" if !leads || self.late > 0 => return Err(800),
            "SetAVTransportURI" => {
                self.changes();
                let uri = arg("CurrentURI").unwrap();
                let leader = uri.strip_prefix("x-rincon:").ok_or(714_u32)?;
                self.groups.retain(|g| *g != group);
                let joined = self.groups.iter_mut().find(|g| g[0] == leader);
                joined.ok_or(701_u32)?.push(player.to_owned());
                String::new()
            }
            "GetVolume" => format!("<CurrentVolume>{}</CurrentVolume>", self.volumes[player]),
            "SetVolume" => {
                let volume = arg("DesiredVolume").unwrap().parse().unwrap();
                self.volumes.insert(player.to_owned(), volume);
                String::new()
            }
            _ => return Err(401),
        })
    }
}

fn serve(mut stream: TcpStream, player: &str, state: &Mutex<State>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let (mut line, mut action, mut length) = (String::new(), String::new(), 0);
    loop {
        line.clear();
        reader.read_line(&mut line)?;
        let Some((name, value)) = line.split_once(':') else {
            if line.trim().is_empty() {
                break;
            }
            continue;
        };
        match name.to_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap(),
            "soapaction" => {
                action = value
                    .trim()
                    .trim_matches('"')
                    .rsplit('#')
                    .next()
                    .unwrap()
                    .to_owned();
            }
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let body = String::from_utf8(body).unwrap();
    let mute = state.lock().unwrap().mute == Some((player.to_owned(), action.clone()));
    if mute {
        let _ = state.lock().unwrap().answer(player, &action, &body);
        return Ok(());
    }
    let faulty = state.lock().unwrap().faulty.contains(&action);
    let (status, answer) = if faulty {
        let fault = "<Envelope><Body><Fault><errorCode>501</errorCode></Fault></Body></Envelope>";
        ("200 OK", fault.to_owned())
    } else if action.is_empty() {
        let doc = format!(
            "<root><device><UDN>uuid:{player}</UDN><roomName>Room</roomName>\
             <modelName>Sonos One</modelName><swGen>2</swGen></device></root>"
        );
        ("200 OK", doc)
    } else {
        match state.lock().unwrap().answer(player, &action, &body) {
            Ok(args) => (
                "200 OK",
                format!(
                    "<Envelope><Body><{action}Response>{args}</{action}Response></Body></Envelope>"
                ),
            ),
            Err(code) => (
                "500 Internal Server Error",
                format!(
                    "<Envelope><Body><Fault><errorCode>{code}</errorCode></Fault></Body></Envelope>"
                ),
            ),
        }
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
        answer.len()
    )
}
