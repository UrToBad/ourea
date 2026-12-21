//! Where players are right now (`--live-players`), asked to a running server through RCON, the
//! remote console every Minecraft server has.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{env, fs};

use anyhow::{Context, Result, bail};

use crate::tiles::json_string;

/// Where pages find the players.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// Read by pages themselves.
    Address(String),
    /// The host and port of a server, which this program asks.
    Rcon(String),
}

/// The file written for pages when they come from a server, in the folder of the map.
pub const FILE: &str = "data/players.js";
const PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);
const PATIENCE: Duration = Duration::from_secs(10);

pub fn parse_source(text: &str) -> Result<Source, String> {
    let Some(server) = text.strip_prefix("rcon://") else { return Ok(Source::Address(text.to_owned())) };
    let server = server.trim_end_matches('/');
    if server.contains('@') {
        return Err("the password goes in the OUREA_RCON_PASSWORD environment variable, not in the address".into());
    }
    let has_port = server.rsplit_once(':').is_some_and(|(host, port)| !host.is_empty() && port.parse::<u16>().is_ok());
    Ok(Source::Rcon(if has_port { server.to_owned() } else { format!("{server}:25575") }))
}

/// The address of an image of the head of any player.
pub fn parse_heads(text: &str) -> Result<String, String> {
    if text.contains("{name}") { Ok(text.to_owned()) } else { Err("`{name}` has to stand for the name of the player".into()) }
}

/// From `OUREA_RCON_PASSWORD`, or from the file `OUREA_RCON_PASSWORD_FILE` names.
pub fn password() -> Result<String> {
    if let Ok(password) = env::var("OUREA_RCON_PASSWORD") {
        return Ok(password);
    }
    let Some(path) = env::var_os("OUREA_RCON_PASSWORD_FILE").map(PathBuf::from) else {
        bail!("give the RCON password of the server (rcon.password in server.properties) in the OUREA_RCON_PASSWORD environment variable")
    };
    let password = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    Ok(password.trim_end_matches(['\r', '\n']).to_owned())
}

/// Keeps the players of `server` up to date in the map of `dir`, for ever.
pub fn follow(server: &str, password: &str, dir: &Path) -> ! {
    let mut count = 0u64;
    let mut write = |players: &[Player]| {
        count += 1;
        // A page may be reading the file: it is written again soon after.
        let path = dir.join(FILE);
        let draft = path.with_extension("part");
        let list: Vec<String> = players.iter().map(Player::to_json).collect();
        let _ = fs::write(&draft, format!("onPlayers([{}],{count});\n", list.join(","))).and_then(|()| fs::rename(&draft, &path));
    };
    let mut pause = PAUSE;
    let mut told = String::new();
    loop {
        let result = Rcon::connect(server, password).and_then(|mut rcon| {
            println!("Following the players of {server}");
            (pause, told) = (PAUSE, String::new());
            loop {
                let asked = Instant::now();
                write(&rcon.players()?);
                std::thread::sleep(PAUSE.saturating_sub(asked.elapsed()));
            }
        });
        let Err::<(), _>(error) = result else { continue };
        write(&[]);
        let problem = format!("{error:#}");
        if problem != told {
            println!("⚠ players of {server}: {problem}");
            told = problem;
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

#[derive(Debug, PartialEq)]
struct Player {
    name: String,
    dimension: &'static str,
    at: [f64; 3],
    yaw: Option<f64>,
}

impl Player {
    fn to_json(&self) -> String {
        let [x, y, z] = self.at;
        let yaw = self.yaw.map_or("null".to_owned(), |yaw| format!("{yaw:.0}"));
        format!(
            "{{\"name\":{},\"dimension\":\"{}\",\"x\":{x:.2},\"y\":{y:.2},\"z\":{z:.2},\"yaw\":{yaw}}}",
            json_string(&self.name),
            self.dimension
        )
    }
}

struct Rcon {
    stream: TcpStream,
    last_id: i32,
}

const COMMAND: i32 = 2;
const LOG_IN: i32 = 3;
/// Longer answers come in several packets, all of this many characters but the last.
const FULL_PACKET: usize = 4096;

impl Rcon {
    fn connect(server: &str, password: &str) -> Result<Rcon> {
        let addresses = server.to_socket_addrs().context("this server is not known")?;
        let mut result = None;
        for address in addresses {
            result = Some(TcpStream::connect_timeout(&address, PATIENCE));
            if let Some(Ok(_)) = result {
                break;
            }
        }
        let stream = result.context("this server has no address")?.context("no answer: is enable-rcon=true in server.properties?")?;
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        stream.set_nodelay(true)?;
        let mut rcon = Rcon { stream, last_id: 0 };
        rcon.send(LOG_IN, password)?;
        // Some servers send an empty packet before the answer.
        loop {
            match rcon.receive()? {
                (-1, ..) => bail!("wrong RCON password"),
                (_, COMMAND, _) => return Ok(rcon),
                _ => {}
            }
        }
    }

    fn send(&mut self, kind: i32, text: &str) -> Result<()> {
        self.last_id = self.last_id % 1_000_000 + 1;
        let mut packet = (text.len() as i32 + 10).to_le_bytes().to_vec();
        packet.extend(self.last_id.to_le_bytes());
        packet.extend(kind.to_le_bytes());
        packet.extend(text.as_bytes());
        packet.extend([0, 0]);
        // In one go: servers drop what comes in pieces.
        self.stream.write_all(&packet).context("the server left")
    }

    /// An id, a kind and a text.
    fn receive(&mut self) -> Result<(i32, i32, String)> {
        let mut number = || -> Result<i32> {
            let mut bytes = [0; 4];
            self.stream.read_exact(&mut bytes).context("the server left")?;
            Ok(i32::from_le_bytes(bytes))
        };
        let (length, id, kind) = (number()?, number()?, number()?);
        if !(10..=4 * FULL_PACKET as i32 + 10).contains(&length) {
            bail!("this is not an RCON server");
        }
        let mut text = vec![0; length as usize - 8];
        self.stream.read_exact(&mut text).context("the server left")?;
        text.truncate(text.len() - 2);
        Ok((id, kind, String::from_utf8_lossy(&text).into_owned()))
    }

    fn ask(&mut self, command: &str) -> Result<String> {
        self.send(COMMAND, command)?;
        let mut answer = String::new();
        loop {
            let (id, _, text) = self.receive()?;
            if id != self.last_id {
                bail!("the server answered something else");
            }
            let is_full = text.encode_utf16().count() >= FULL_PACKET;
            answer.push_str(&text);
            if !is_full || !self.has_more()? {
                return Ok(answer);
            }
        }
    }

    /// Whether another packet follows at once.
    fn has_more(&mut self) -> Result<bool> {
        self.stream.set_read_timeout(Some(Duration::from_millis(250)))?;
        let peeked = self.stream.peek(&mut [0]);
        self.stream.set_read_timeout(Some(PATIENCE))?;
        match peeked {
            Ok(count) => Ok(count > 0),
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Without the spectators: they are not meant to be seen.
    fn players(&mut self) -> Result<Vec<Player>> {
        let mut players = Vec::new();
        for dimension in ["overworld", "the_nether", "the_end"] {
            // With a distance, only those of the dimension are chosen.
            let command = format!("execute in minecraft:{dimension} as @a[distance=0..,gamemode=!spectator] run data get entity @s Pos");
            players.extend(entity_data(&self.ask(&command)?).filter_map(|(name, data)| {
                Some(Player { name, dimension, at: numbers(data).try_into().ok()?, yaw: None })
            }));
        }
        if !players.is_empty() {
            turn(&mut players, &self.ask("execute as @a[gamemode=!spectator] run data get entity @s Rotation")?);
        }
        Ok(players)
    }
}

fn turn(players: &mut [Player], rotations: &str) {
    for (name, data) in entity_data(rotations) {
        if let Some(player) = players.iter_mut().find(|player| player.name == name) {
            player.yaw = numbers(data).first().copied();
        }
    }
}

/// `[1.5d, 64.0d, -3.0d]`
fn numbers(data: &str) -> Vec<f64> {
    let numbers = data.trim_matches(['[', ']']).split(',').map(|number| number.trim().trim_end_matches(['d', 'f']).parse());
    numbers.filter_map(Result::ok).filter(|number: &f64| number.is_finite()).collect()
}

/// Names and lists, from `Alice has the following entity data: [0.5d, 64.0d, 0.5d]`. Answers about
/// several players follow each other, on the same line or not.
fn entity_data(answer: &str) -> impl Iterator<Item = (String, &str)> {
    const SAYS: &str = " has the following entity data: ";
    let mut rest = answer;
    std::iter::from_fn(move || {
        let (name, after) = rest.split_once(SAYS)?;
        let data;
        (data, rest) = after.split_at(after.find(']')? + 1);
        Some((without_colours(name.trim()), data))
    })
}

/// Without the `§a` codes plugins put in names.
fn without_colours(name: &str) -> String {
    let mut characters = name.chars();
    let mut plain = String::new();
    while let Some(character) = characters.next() {
        if character == '§' { characters.next(); } else { plain.push(character) }
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn sources_are_read() {
        assert_eq!(parse_source("rcon://localhost"), Ok(Source::Rcon("localhost:25575".into())));
        assert_eq!(parse_source("rcon://10.0.0.1:1234/"), Ok(Source::Rcon("10.0.0.1:1234".into())));
        assert_eq!(parse_source("/api/players"), Ok(Source::Address("/api/players".into())));
        assert!(parse_source("rcon://:secret@localhost").is_err());
        assert!(parse_heads("https://example.com/{name}.png").is_ok());
        assert!(parse_heads("https://example.com/Alice.png").is_err());
    }

    #[test]
    fn answers_about_players_are_put_together() {
        // The first two as a Paper server wrote them.
        let places = "Alice has the following entity data: [40.5d, 150.0d, -40.5d]§a[VIP] Bob has the following entity data: [0.0d, -5.0d, 1.0E7d]";
        let read: Vec<_> = entity_data(places).map(|(name, data)| (name, numbers(data))).collect();
        assert_eq!(read, [("Alice".to_owned(), vec![40.5, 150.0, -40.5]), ("[VIP] Bob".to_owned(), vec![0.0, -5.0, 1e7])]);
        assert_eq!(entity_data("No entity was found").count(), 0);

        let player = |name: &str| Player { name: name.into(), dimension: "the_nether", at: [1.5, 64.0, -3.25], yaw: None };
        let mut players = [player("Alice"), player("[VIP] Bob")];
        turn(&mut players, "[VIP] Bob has the following entity data: [-90.5f, 10.0f]\nCarol has the following entity data: [0.0f, 0.0f]");
        assert_eq!(players.each_ref().map(|player| player.yaw), [None, Some(-90.5)]);
        assert_eq!(players[0].to_json(), r#"{"name":"Alice","dimension":"the_nether","x":1.50,"y":64.00,"z":-3.25,"yaw":null}"#);
    }

    #[test]
    fn long_answers_come_in_pieces() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let long = "é".repeat(FULL_PACKET) + "end";
        let sent = long.clone();
        let server = std::thread::spawn(move || {
            for right_password in [false, true] {
                // The same packets, seen from the other side.
                let mut server = Rcon { stream: listener.accept().unwrap().0, last_id: 0 };
                let (id, kind, password) = server.receive().unwrap();
                assert_eq!((kind, password.as_str()), (LOG_IN, "secret"));
                server.last_id = if right_password { id - 1 } else { -2 };
                server.send(COMMAND, "").unwrap();
                if right_password {
                    let (id, _, command) = server.receive().unwrap();
                    assert_eq!(command, "list");
                    let cut = 2 * FULL_PACKET;
                    for piece in [&sent[..cut], &sent[cut..]] {
                        server.last_id = id - 1;
                        server.send(0, piece).unwrap();
                    }
                }
            }
        });
        assert!(Rcon::connect(&address, "secret").is_err_and(|error| error.to_string().contains("password")));
        assert_eq!(Rcon::connect(&address, "secret").unwrap().ask("list").unwrap(), long);
        server.join().unwrap();
    }
}
