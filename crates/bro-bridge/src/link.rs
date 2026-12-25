//! Another computer's Bro as data, for a window that shows it as its own workspace.
//!
//! [`Link`] keeps one live socket to that computer's bridge (through the person's account, see [`crate::reach`]) and
//! speaks what the phone app speaks, so it works with whatever version of Bro runs there. It holds the computer's
//! sessions, projects and launch profiles as they stand now ([`World`]), carries any number of terminals at once
//! ([`Pty`]: a reader and a writer like a local one's), and makes the bridge's other requests ([`Link::call`]).
//!
//! - A line that drops is dialled again by itself. Every open terminal then gets a fresh picture of its screen, so
//!   nothing printed meanwhile is missing. Keys pressed while the line is down are dropped, never sent late.
//! - Nothing here ends a session there by accident: only [`Link::kill`] does. Dropping a [`Pty`] or the [`Link`]
//!   stops watching.

mod talk;
pub use talk::Talk;

pub use crate::model::{TerminalProfile as Profile, TerminalProject as Project, TerminalSessionSummary as Session};
use crate::reach::{HELLO, Reach, Socket, refusal, runtime};
use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, Method, header};
use bro_core::{jsh, justconnect as jc};
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;
use tokio::sync::{mpsc::UnboundedSender, watch};
use tokio_tungstenite::tungstenite::Message;

/// How often the other bridge is asked for a sign of life, and how long without one means the line is dead.
const PING: Duration = Duration::from_secs(15);
const SILENCE: Duration = Duration::from_secs(45);
/// Between tries to get a lost line back: the first, and the longest.
const RETRY: Duration = Duration::from_millis(600);
const RETRY_MAX: Duration = Duration::from_secs(20);

/// Something about the other computer changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// The line is up: everything in [`Link::world`] is current.
    Up,
    /// The line is down and being dialled again. Why, in words.
    Down(String),
    /// [`Link::world`] moved.
    World,
    /// Bro there wants something said (an agent finished, a program rang).
    Said { session: Option<String>, title: String, body: String },
    /// What was asked over the line couldn't be done.
    Refused(String),
}

/// What the other computer has now.
#[derive(Clone, Debug, Default)]
pub struct World {
    /// The oldest first.
    pub sessions: Vec<Session>,
    pub projects: Vec<Project>,
    pub profiles: Vec<Profile>,
}

/// Why a request wasn't done. `status` is the bridge's, or 0 when it wasn't reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// What a terminal's reader is given, in order.
enum Chunk {
    /// The screen anew, at its size: what came before is replaced.
    Screen { rows: u16, cols: u16, bytes: Vec<u8> },
    Size(u16, u16),
    Data(Vec<u8>),
}

struct Stream {
    tx: Sender<Chunk>,
    /// as last told to its reader
    size: (u16, u16),
    /// what this window asked for (asked again when the line comes back)
    wanted: Option<(u16, u16)>,
}

struct Shared {
    reach: Reach,
    world: Mutex<World>,
    streams: Mutex<HashMap<String, Stream>>,
    /// To the socket, while there is one.
    out: Mutex<Option<UnboundedSender<Message>>>,
    /// Nobody is looking: the list is kept current, the terminals aren't.
    resting: AtomicBool,
    /// Why the line is down, while it is.
    down: Mutex<Option<String>>,
    ear: Mutex<Option<Ear>>,
}

/// Who hears the news.
type Ear = Arc<dyn Fn(News) + Send + Sync>;

/// A connection to another computer's Bro, until this is dropped.
pub struct Link {
    shared: Arc<Shared>,
    stop: watch::Sender<bool>,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Link({})", self.shared.reach.computer)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.send_replace(true);
        *self.shared.ear.lock() = None;
        // the readers end with it
        self.shared.streams.lock().clear();
    }
}

impl Link {
    /// Reach `computer`, on `stored`'s account. Blocks until its Bro has said what it has; the error says what
    /// stands in the way, in the account server's own words where it has them.
    pub fn open(stored: &jsh::Stored, computer: &str) -> anyhow::Result<Link> {
        let ticket = jc::open_computer(stored, computer)?;
        let reach = Reach::new(stored, computer, ticket)?;
        let shared = Arc::new(Shared {
            reach,
            world: Mutex::default(),
            streams: Mutex::default(),
            out: Mutex::default(),
            resting: AtomicBool::new(false),
            down: Mutex::default(),
            ear: Mutex::default(),
        });
        let (stop, stopped) = watch::channel(false);
        runtime().block_on(async {
            let mut socket = shared.reach.dial().await.map_err(|why| anyhow::anyhow!("{why}"))?;
            let hello = tokio::time::timeout(HELLO, next_json(&mut socket)).await.ok().flatten();
            let Some(hello) = hello.filter(|h| h["type"] == "hello") else {
                anyhow::bail!("Bro on that computer closed the connection. Check that it’s open there, then try again.");
            };
            shared.hear(&hello);
            let shared = shared.clone();
            tokio::spawn(async move { keep(shared, socket, stopped).await });
            Ok(())
        })?;
        Ok(Link { shared, stop })
    }

    /// `ear` hears what changes from now on, on a thread of the link's. (Look at [`Link::world`] once it's set.)
    pub fn listen(&self, ear: impl Fn(News) + Send + Sync + 'static) {
        *self.shared.ear.lock() = Some(Arc::new(ear));
    }

    pub fn world(&self) -> World {
        self.shared.world.lock().clone()
    }

    /// Why the line is down (None while it's up).
    pub fn down(&self) -> Option<String> {
        self.shared.down.lock().clone()
    }

    /// The line is up now.
    pub fn up(&self) -> bool {
        self.shared.out.lock().is_some()
    }

    /// `true`: nobody is looking at this computer. Its terminals stop coming over (and stop counting as watched
    /// there) until someone looks again.
    pub fn rest(&self, resting: bool) {
        if self.shared.resting.swap(resting, Ordering::SeqCst) == resting {
            return;
        }
        for id in self.shared.streams.lock().keys() {
            self.shared.watch(id, !resting);
        }
    }

    pub fn resting(&self) -> bool {
        self.shared.resting.load(Ordering::SeqCst)
    }

    /// Watch session `id`'s terminal. Its reader starts with the screen as it stands.
    pub fn attach(&self, id: &str) -> Pty {
        let (tx, rx) = channel();
        let size = self.shared.world.lock().sessions.iter().find(|s| s.id == id).map_or((24, 80), |s| (s.rows, s.cols));
        self.shared.streams.lock().insert(id.to_string(), Stream { tx, size, wanted: None });
        if !self.shared.resting.load(Ordering::SeqCst) {
            self.shared.watch(id, true);
        }
        Pty { id: id.to_string(), shared: self.shared.clone(), rx: Some(rx) }
    }

    /// End session `id` there.
    pub fn kill(&self, id: &str) {
        self.shared.say(json!({ "type": "kill", "sessionId": id }));
    }

    pub fn rename(&self, id: &str, title: &str) {
        self.shared.say(json!({ "type": "rename", "sessionId": id, "title": title }));
    }

    /// One of the bridge's requests, with its answer (Null when it has none). Blocks: never on a window's thread.
    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Refusal> {
        let bytes = body.map(|b| Bytes::from(b.to_string())).unwrap_or_default();
        let kind = body.map(|_| "application/json");
        runtime().block_on(async {
            let answer = self.shared.ask(method, path, kind, bytes).await?;
            let bytes = answer.bytes().await.map_err(|_| unreached())?;
            if bytes.is_empty() {
                return Ok(Value::Null);
            }
            serde_json::from_slice(&bytes).map_err(|_| Refusal { status: 0, message: "Bro on that computer gave an answer this one can’t read.".into() })
        })
    }

    /// Send a file's bytes. Blocks.
    pub fn send(&self, path: &str, content_type: &str, bytes: Vec<u8>) -> Result<Value, Refusal> {
        runtime().block_on(async {
            let answer = self.shared.ask("POST", path, Some(content_type), bytes.into()).await?;
            answer.json().await.map_err(|_| unreached())
        })
    }

    /// Fetch a file into `to`, at most `limit` bytes of it. Blocks.
    pub fn fetch(&self, path: &str, to: &Path, limit: u64) -> Result<(), Refusal> {
        let local = |e: std::io::Error| Refusal { status: 0, message: format!("Couldn’t keep the file here: {e}") };
        let too_big = || Refusal { status: 413, message: format!("That file is over {} MB: open it on the computer it’s on.", limit / (1024 * 1024)) };
        runtime().block_on(async {
            let answer = self.shared.ask("GET", path, None, Bytes::new()).await?;
            if answer.content_length().is_some_and(|n| n > limit) {
                return Err(too_big());
            }
            // whole or not at all: the name appears once the last byte is in
            let part = to.with_extension("part");
            let mut file = std::fs::File::create(&part).map_err(local)?;
            let mut had = 0u64;
            let mut body = answer.bytes_stream();
            while let Some(bytes) = body.next().await {
                let bytes = bytes.map_err(|_| unreached())?;
                had += bytes.len() as u64;
                if had > limit {
                    drop(file);
                    let _ = std::fs::remove_file(&part);
                    return Err(too_big());
                }
                file.write_all(&bytes).map_err(local)?;
            }
            drop(file);
            std::fs::rename(&part, to).map_err(local)
        })
    }
}

fn unreached() -> Refusal {
    Refusal { status: 0, message: "The connection to that computer dropped. Try again.".into() }
}

/// `value` as part of a path or a query.
pub fn escape(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>().replace('+', "%20")
}

impl Shared {
    fn tell(&self, news: News) {
        let ear = self.ear.lock().clone();
        if let Some(ear) = ear {
            ear(news);
        }
    }

    fn lost(&self, why: String) {
        *self.down.lock() = Some(why.clone());
        self.tell(News::Down(why));
    }

    fn say(&self, message: Value) -> bool {
        self.out.lock().as_ref().is_some_and(|out| out.send(Message::Text(message.to_string().into())).is_ok())
    }

    /// Start or stop the terminal of session `id` coming over.
    fn watch(&self, id: &str, on: bool) {
        // each terminal has a slot of its own, named after it
        self.say(if on { json!({ "type": "subscribe", "sessionId": id, "slot": id }) } else { json!({ "type": "unsubscribe", "slot": id }) });
    }

    async fn ask(&self, method: &str, path: &str, kind: Option<&str>, body: Bytes) -> Result<reqwest::Response, Refusal> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| unreached())?;
        let mut headers = HeaderMap::new();
        if let Some(kind) = kind.and_then(|k| HeaderValue::from_str(k).ok()) {
            headers.insert(header::CONTENT_TYPE, kind);
        }
        let answer = self.reach.ask(method, path, &headers, body).await.map_err(|message| Refusal { status: 0, message })?;
        if answer.status().is_success() {
            return Ok(answer);
        }
        let (status, message) = refusal(answer).await;
        Err(Refusal { status, message })
    }

    /// Take in one of the bridge's messages.
    fn hear(&self, said: &Value) {
        let id = said["sessionId"].as_str().unwrap_or_default();
        match said["type"].as_str().unwrap_or_default() {
            "hello" => {
                {
                    let mut w = self.world.lock();
                    w.sessions = sessions(&said["sessions"]);
                    w.projects = each(&said["projects"]);
                    w.profiles = each(&said["profiles"]);
                }
                self.tell(News::World);
            }
            "sessions" => {
                self.world.lock().sessions = sessions(&said["sessions"]);
                self.tell(News::World);
            }
            "session" | "exit" => {
                let Ok(one) = serde_json::from_value::<Session>(said["session"].clone()) else { return };
                self.sized(&one);
                {
                    let mut w = self.world.lock();
                    match w.sessions.iter_mut().find(|s| s.id == one.id) {
                        Some(held) => *held = one,
                        None => {
                            w.sessions.push(one);
                            order(&mut w.sessions);
                        }
                    }
                }
                self.tell(News::World);
            }
            "projects" => {
                self.world.lock().projects = each(&said["projects"]);
                self.tell(News::World);
            }
            "profiles" => {
                self.world.lock().profiles = each(&said["profiles"]);
                self.tell(News::World);
            }
            "snapshot" => {
                let mut streams = self.streams.lock();
                let Some(stream) = streams.get_mut(id) else { return };
                let side = |key: &str, or: u16| said["session"][key].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|n| *n > 0).unwrap_or(or);
                stream.size = (side("rows", stream.size.0), side("cols", stream.size.1));
                let screen = said["screen"].as_str().unwrap_or_default().as_bytes().to_vec();
                let _ = stream.tx.send(Chunk::Screen { rows: stream.size.0, cols: stream.size.1, bytes: screen });
            }
            "output" => {
                if let Some(stream) = self.streams.lock().get(id) {
                    let _ = stream.tx.send(Chunk::Data(said["data"].as_str().unwrap_or_default().as_bytes().to_vec()));
                }
            }
            "notify" => {
                let text = |key: &str| said[key].as_str().unwrap_or_default().to_string();
                self.tell(News::Said { session: said["sessionId"].as_str().map(str::to_string), title: text("title"), body: text("body") });
            }
            "error" => {
                if let Some(why) = said["message"].as_str() {
                    self.tell(News::Refused(why.to_string()));
                }
            }
            _ => {}
        }
    }

    /// The program's size changed there: its reader hears it between the output before and after.
    fn sized(&self, s: &Session) {
        if let Some(stream) = self.streams.lock().get_mut(&s.id)
            && stream.size != (s.rows, s.cols)
        {
            stream.size = (s.rows, s.cols);
            let _ = stream.tx.send(Chunk::Size(s.rows, s.cols));
        }
    }

    fn ask_size(&self, id: &str, (rows, cols): (u16, u16)) {
        self.say(json!({ "type": "resize", "sessionId": id, "cols": cols, "rows": rows }));
    }
}

/// Every item that can be read (one a newer Bro words differently is left out, not the rest).
fn each<T: serde::de::DeserializeOwned>(list: &Value) -> Vec<T> {
    list.as_array().into_iter().flatten().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect()
}

fn sessions(list: &Value) -> Vec<Session> {
    let mut list = each::<Session>(list);
    order(&mut list);
    list
}

fn order(list: &mut [Session]) {
    list.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
}

async fn next_json(socket: &mut Socket) -> Option<Value> {
    while let Some(Ok(message)) = socket.next().await {
        match message {
            Message::Text(text) => return serde_json::from_str(text.as_str()).ok(),
            Message::Close(_) => return None,
            _ => {}
        }
    }
    None
}

/// Carry the line until the link is dropped, dialling again whenever it goes.
async fn keep(shared: Arc<Shared>, first: Socket, mut stop: watch::Receiver<bool>) {
    let mut socket = Some(first);
    let mut wait = RETRY;
    loop {
        if let Some(line) = socket.take() {
            let up = tokio::time::Instant::now();
            tokio::select! {
                _ = carry(&shared, line) => {}
                _ = stop.wait_for(|stop| *stop) => {}
            }
            *shared.out.lock() = None;
            if *stop.borrow() {
                return;
            }
            // one that keeps dropping at once isn't dialled at once
            if up.elapsed() > RETRY_MAX {
                wait = RETRY;
            }
            shared.lost("The connection dropped.".into());
        }
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = stop.wait_for(|stop| *stop) => return,
        }
        wait = (wait * 2).min(RETRY_MAX);
        tokio::select! {
            dialled = shared.reach.dial() => match dialled {
                Ok(line) => socket = Some(line),
                Err(why) => shared.lost(why),
            },
            _ = stop.wait_for(|stop| *stop) => return,
        }
    }
}

/// One line, until it ends.
async fn carry(shared: &Shared, line: Socket) {
    let (mut to_there, mut from_there) = line.split();
    let (out, mut queued) = tokio::sync::mpsc::unbounded_channel::<Message>();
    *shared.out.lock() = Some(out);
    // the terminals open here, at the sizes they had: each answers with its screen
    if !shared.resting.load(Ordering::SeqCst) {
        let open: Vec<_> = shared.streams.lock().iter().map(|(id, s)| (id.clone(), s.wanted)).collect();
        for (id, wanted) in open {
            shared.watch(&id, true);
            if let Some(size) = wanted {
                shared.ask_size(&id, size);
            }
        }
    }
    *shared.down.lock() = None;
    shared.tell(News::Up);
    let down = async {
        while let Ok(Some(Ok(message))) = tokio::time::timeout(SILENCE, from_there.next()).await {
            match message {
                Message::Text(text) => {
                    if let Ok(said) = serde_json::from_str::<Value>(text.as_str()) {
                        shared.hear(&said);
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    };
    let up = async {
        let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + PING, PING);
        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let message = tokio::select! {
                message = queued.recv() => match message {
                    Some(message) => message,
                    None => break,
                },
                _ = ping.tick() => Message::Text(r#"{"type":"ping"}"#.into()),
            };
            if !matches!(tokio::time::timeout(SILENCE, to_there.send(message)).await, Ok(Ok(()))) {
                break;
            }
        }
        let _ = to_there.close().await;
    };
    tokio::select! {
        _ = down => {}
        _ = up => {}
    }
}

/// A session's terminal there, watched from here until this is dropped (the session runs on).
pub struct Pty {
    id: String,
    shared: Arc<Shared>,
    rx: Option<Receiver<Chunk>>,
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.shared.streams.lock().remove(&self.id);
        self.shared.watch(&self.id, false);
    }
}

impl Pty {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// What the program prints; `sized` hears each size it changes to, exactly where in the output it does. Ends
    /// with the link. Once.
    pub fn reader(&mut self, sized: impl FnMut(u16, u16) + Send + 'static) -> Option<Box<dyn Read + Send>> {
        Some(Box::new(Output { rx: self.rx.take()?, sized: Box::new(sized), left: VecDeque::new() }))
    }

    pub fn writer(&self) -> Box<dyn Write + Send> {
        Box::new(Input { id: self.id.clone(), shared: self.shared.clone(), held: vec![] })
    }

    /// Ask for a size. The program's own follows when Bro there agrees (it keeps its own tile's while the session is
    /// on its screen).
    pub fn resize(&self, rows: u16, cols: u16) {
        if let Some(stream) = self.shared.streams.lock().get_mut(&self.id) {
            stream.wanted = Some((rows, cols));
        }
        self.shared.ask_size(&self.id, (rows, cols));
    }
}

struct Output {
    rx: Receiver<Chunk>,
    sized: Box<dyn FnMut(u16, u16) + Send>,
    left: VecDeque<u8>,
}

impl Read for Output {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.left.is_empty() {
            match self.rx.recv() {
                Err(_) => return Ok(0),
                Ok(Chunk::Size(rows, cols)) => (self.sized)(rows, cols),
                Ok(Chunk::Data(bytes)) => self.left = bytes.into(),
                Ok(Chunk::Screen { rows, cols, bytes }) => {
                    (self.sized)(rows, cols);
                    // the picture replaces whatever was here (an earlier line's)
                    self.left = b"\x1bc".iter().copied().chain(bytes).collect();
                }
            }
        }
        self.left.read(buf)
    }
}

struct Input {
    id: String,
    shared: Arc<Shared>,
    /// a character cut in two between writes
    held: Vec<u8>,
}

impl Write for Input {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.held.extend_from_slice(bytes);
        let whole = match std::str::from_utf8(&self.held) {
            Ok(_) => self.held.len(),
            // cut short: the rest comes with the next write. Anything else isn't text at all, and goes as it reads
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => self.held.len(),
        };
        if whole > 0 {
            let text = String::from_utf8_lossy(&self.held[..whole]).into_owned();
            self.held.drain(..whole);
            // (with the line down it's dropped: a key must never land long after it was pressed)
            self.shared.say(json!({ "type": "input", "sessionId": self.id, "data": text }));
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
