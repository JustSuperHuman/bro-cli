//! A session on another computer, as its pane here holds it (`bro_bridge::link`). The pane draws and scrolls like any
//! other; what the program does, and everything typed into it, crosses that computer's own Bro.
//!
//! - Messages go whole: Bro there pastes them into the agent and presses Enter, so a slow line can't pull a message
//!   and its Enter apart. Pictures are sent over first. Keys go as they're pressed.
//! - What the session is up to is what that computer says ([`Far::activity`]); a question on the screen shows here as
//!   soon as it's drawn.

use crate::focus::Part;
use crate::pane::Activity;
use bro_bridge::link::{Link, Session, escape};
use bro_bridge::{Attention, AttentionState};
use bro_core::Harness;
use bro_core::catalogue::{Level, ModelChoice};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

/// How long Bro there may wait for an agent that is still starting before it types a message.
const INTAKE_MS: u64 = 60_000;
/// A picture's path is pasted, then the agent gets this long to read the file.
const PICTURE_SETTLE: Duration = Duration::from_millis(500);
/// The largest file fetched to be shown here.
pub const FETCH_LIMIT: u64 = 200 * 1024 * 1024;

/// Another computer this window is connected to: the line to its Bro, and copies of the files looked at from here.
/// Both go when the last pane and the workspace let go of it.
pub struct Computer {
    pub name: String,
    pub link: Link,
    /// Made with the first file, deleted with this.
    dir: Mutex<Option<tempfile::TempDir>>,
    kept: AtomicUsize,
    pictures: Mutex<HashMap<String, Picture>>,
}

impl std::fmt::Debug for Computer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Computer").field("name", &self.name).finish_non_exhaustive()
    }
}

/// A picture there, for showing small here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Picture {
    Coming,
    Here(PathBuf),
    /// It couldn't be fetched (moved, or not this session's to show).
    No,
}

impl Computer {
    pub fn new(name: impl Into<String>, link: Link) -> Computer {
        Computer { name: name.into(), link, dir: Mutex::default(), kept: AtomicUsize::new(0), pictures: Mutex::default() }
    }

    /// Where the next file kept here goes, under its own name.
    fn room(&self, name: &str) -> Result<PathBuf, String> {
        let failed = |e: std::io::Error| format!("Couldn’t keep the file here: {e}");
        let mut dir = self.dir.lock();
        if dir.is_none() {
            *dir = Some(tempfile::Builder::new().prefix("bro-away-").tempdir().map_err(failed)?);
        }
        let folder = dir.as_ref().map(|d| d.path().join(self.kept.fetch_add(1, Ordering::Relaxed).to_string())).unwrap_or_default();
        std::fs::create_dir_all(&folder).map_err(failed)?;
        // its name comes from another computer: only what this one takes in a file name
        let name: String = name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
        let name = name.trim_matches([' ', '.']);
        Ok(folder.join(if name.is_empty() { "file" } else { name }))
    }

    /// A copy of `file` as it is there now. Blocks.
    pub fn copy(&self, session: &str, file: &str) -> Result<PathBuf, String> {
        let to = self.room(leaf(file))?;
        self.link.fetch(&path(session, &format!("raw?path={}", escape(file))), &to, FETCH_LIMIT).map_err(|e| e.message)?;
        Ok(to)
    }

    /// A copy of a picture there, fetched the first time it's asked for (`wake` once it's here, or won't be).
    pub fn picture(self: &Arc<Self>, session: &str, file: &str, wake: impl FnOnce() + Send + 'static) -> Picture {
        match self.pictures.lock().entry(file.to_string()) {
            std::collections::hash_map::Entry::Occupied(e) => return e.get().clone(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(Picture::Coming),
        };
        let (me, session, file) = (self.clone(), session.to_string(), file.to_string());
        std::thread::spawn(move || {
            let copied = me.copy(&session, &file);
            me.pictures.lock().insert(file, copied.map_or(Picture::No, Picture::Here));
            wake();
        });
        Picture::Coming
    }
}

/// The model and thinking a session there runs on, and what it can switch to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Controls {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub models: Arc<Vec<ModelChoice>>,
    pub levels: Vec<Level>,
    pub default_level: Option<String>,
}

impl Controls {
    fn read(said: &Value) -> Controls {
        let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
        let levels: Vec<Level> = said["levels"].as_array().into_iter().flatten().filter_map(|l| Some(Level { id: text(&l["id"])?, detail: text(&l["detail"]) })).collect();
        let models = said["models"].as_array().into_iter().flatten()
            .filter_map(|m| Some(ModelChoice { id: text(&m["id"])?, name: text(&m["name"])?, detail: text(&m["detail"]), levels: vec![], default_level: None }))
            .collect();
        Controls { model: text(&said["model"]), effort: text(&said["effort"]), models: Arc::new(models), levels, default_level: text(&said["defaultLevel"]) }
    }
}

/// Something asked of the computer: the last answer, kept while it's asked again.
struct Asked<T> {
    got: Option<T>,
    asking: bool,
    at: Option<Instant>,
}

impl<T> Default for Asked<T> {
    fn default() -> Self {
        Asked { got: None, asking: false, at: None }
    }
}

impl<T> Asked<T> {
    /// Whether to ask now: nobody is, and the last answer is older than `age`.
    fn begin(&mut self, age: Duration) -> bool {
        let due = !self.asking && self.at.is_none_or(|at| at.elapsed() >= age);
        self.asking |= due;
        due
    }

    fn end(&mut self, got: Option<T>) {
        (self.asking, self.at) = (false, Some(Instant::now()));
        if got.is_some() {
            self.got = got;
        }
    }
}

/// A list that couldn't be read, or was still being put together there, is asked for again after this.
const AGAIN: Duration = Duration::from_secs(3);
/// How long a session's commands are good for.
const COMMANDS_FOR: Duration = Duration::from_secs(60);

/// A message, and who hears how it went.
type Letter = (Vec<Part>, bool, Box<dyn FnOnce(Result<(), String>) + Send>);

pub struct Far {
    pub on: Arc<Computer>,
    /// The session as that computer last described it.
    pub said: Session,
    /// Messages leave in the order they were written, one at a time.
    post: Mutex<Option<Sender<Letter>>>,
    /// A message that couldn't be given to the session (a toast says so).
    pub(super) errors: Arc<Mutex<Vec<String>>>,
    controls: Arc<Mutex<Asked<Controls>>>,
    commands: Arc<Mutex<Asked<Arc<Vec<crate::focus::Command>>>>>,
    /// Its pane, once its screen is followed.
    pub(super) waker: Option<crate::pane::Waker>,
}

impl Far {
    pub fn new(on: Arc<Computer>, said: Session) -> Far {
        Far { on, said, post: Mutex::new(None), errors: Arc::default(), controls: Arc::default(), commands: Arc::default(), waker: None }
    }

    /// The model and thinking it runs on, as last read.
    pub fn controls(&self) -> Option<Controls> {
        self.controls.lock().got.clone()
    }

    /// Read them (again, with `fresh`: that computer reads its own list again too).
    pub fn ask_controls(&self, fresh: bool, wake: impl FnOnce() + Send + 'static) {
        {
            let mut c = self.controls.lock();
            let ready = c.got.as_ref().is_some_and(|c| !c.models.is_empty());
            if ready && !fresh || !c.begin(if fresh { Duration::ZERO } else { AGAIN }) {
                return;
            }
        }
        let (on, controls, path) = (self.on.clone(), self.controls.clone(), self.path(if fresh { "focus-controls?refresh=true" } else { "focus-controls" }));
        std::thread::spawn(move || {
            controls.lock().end(on.link.call("GET", &path, None).ok().map(|said| Controls::read(&said)));
            wake();
        });
    }

    /// Switch its model or thinking (`kind`: "model" or "thinking"). `heard`: why it wasn't done.
    pub fn choose(&self, kind: &'static str, value: String, heard: impl FnOnce(Option<String>) + Send + 'static) {
        let (on, controls, path) = (self.on.clone(), self.controls.clone(), self.path("focus-controls"));
        std::thread::spawn(move || match on.link.call("POST", &path, Some(&json!({ "kind": kind, "value": value }))) {
            Ok(said) => {
                controls.lock().end(Some(Controls::read(&said)));
                heard(None);
            }
            Err(e) => heard(Some(e.message)),
        });
    }

    /// The commands its agent takes, as last read; `wake` once newer ones are here.
    pub fn commands(&self, wake: impl FnOnce() + Send + 'static) -> Option<Arc<Vec<crate::focus::Command>>> {
        let mut c = self.commands.lock();
        let age = if c.got.is_some() { COMMANDS_FOR } else { AGAIN };
        if c.begin(age) {
            let (on, asked, id) = (self.on.clone(), self.commands.clone(), self.said.id.clone());
            std::thread::spawn(move || {
                asked.lock().end(commands(&on.link, &id).map(Arc::new));
                wake();
            });
        }
        c.got.clone()
    }

    /// Tell that computer its notice was read here.
    pub fn seen(&self, event: String) {
        let (on, path) = (self.on.clone(), self.path("seen"));
        std::thread::spawn(move || {
            let _ = on.link.call("POST", &path, Some(&json!({ "eventId": event })));
        });
    }

    /// Put away what it asks on that computer too (a Bro from before that is left as it is).
    pub fn dismiss(&self) {
        let (on, path) = (self.on.clone(), self.path("dismiss"));
        std::thread::spawn(move || {
            let _ = on.link.call("POST", &path, None);
        });
    }

    /// `tail` of this session's part of the bridge there.
    pub fn path(&self, tail: &str) -> String {
        path(&self.said.id, tail)
    }

    /// The agent it runs now. Its Bro says so once the agent has drawn something.
    pub fn agent(said: &Session) -> Option<Harness> {
        said.agent.as_deref().and_then(|a| Harness::ALL.into_iter().find(|h| h.label() == a))
    }

    /// Its conversation, for the agents that have one, once its screen is followed.
    pub(super) fn conversation(&self) -> Option<super::insights::Insights> {
        let waker = self.waker.clone()?;
        matches!(Far::agent(&self.said), Some(Harness::Claude | Harness::Codex)).then(|| super::insights::Insights::far(&self.on, self.said.id.clone(), waker))
    }

    pub fn attention(&self) -> Option<&Attention> {
        self.said.attention.as_ref()
    }

    pub fn activity(&self) -> Option<Activity> {
        Some(match self.attention()?.state {
            AttentionState::Blocked => Activity::Blocked,
            AttentionState::Working => Activity::Working,
            AttentionState::Done | AttentionState::Idle => Activity::Idle,
        })
    }

    /// Send a message (`submit`: with its Enter). `heard` is told once Bro there has typed it, or why it wasn't.
    pub(super) fn send(&self, parts: Vec<Part>, submit: bool, heard: impl FnOnce(Result<(), String>) + Send + 'static) {
        let mut post = self.post.lock();
        let tx = post.get_or_insert_with(|| {
            let (tx, rx) = channel::<Letter>();
            let (on, id) = (Arc::downgrade(&self.on), self.said.id.clone());
            let _ = std::thread::Builder::new().name("bro-far-post".into()).spawn(move || {
                while let Ok((parts, submit, heard)) = rx.recv() {
                    let gone = || Err("You left that computer before it was sent.".to_string());
                    heard(on.upgrade().map_or_else(gone, |on| deliver(&on.link, &id, &parts, submit)));
                }
            });
            tx
        });
        if let Err(back) = tx.send((parts, submit, Box::new(heard))) {
            (back.0.2)(Err("The session has closed.".into()));
        }
    }
}

pub fn path(id: &str, tail: &str) -> String {
    format!("/api/sessions/{}/{tail}", escape(id))
}

/// Give a message to the session: its pictures cross first, so one that can't leaves nothing half typed.
fn deliver(link: &Link, id: &str, parts: &[Part], submit: bool) -> Result<(), String> {
    let mut pieces: Vec<(String, bool)> = vec![];
    for part in parts {
        match part {
            Part::Text(t) if t.is_empty() => {}
            Part::Text(t) => pieces.push((t.replace("\r\n", "\n").replace('\r', "\n"), false)),
            Part::Picture(p) => pieces.push((format!("\"{}\"", upload(link, id, p)?), true)),
        }
    }
    // (guardPrompt: a question that came up there meanwhile isn't answered by this message's Enter)
    let compose = |text: &str, submit: bool| {
        link.call("POST", &path(id, "compose"), Some(&json!({ "text": text, "submit": submit, "guardPrompt": true, "waitMs": INTAKE_MS }))).map_err(|e| e.message)
    };
    let last = pieces.len().saturating_sub(1);
    for (i, (text, picture)) in pieces.iter().enumerate() {
        // Enter goes with the last words; after a picture it waits until the agent has the file
        let enter = submit && i == last && !picture;
        compose(text, enter)?;
        if *picture {
            std::thread::sleep(PICTURE_SETTLE);
        }
        if enter {
            return Ok(());
        }
    }
    if submit {
        compose("", true)?;
    }
    Ok(())
}

/// Put a picture or a video on that computer, for `id`'s agent. Its path there. Blocks.
pub fn upload(link: &Link, id: &str, file: &Path) -> Result<String, String> {
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mime = kind_of(file).ok_or_else(|| format!("{name} can’t be sent to another computer. Pictures and videos can."))?;
    let bytes = std::fs::read(file).map_err(|e| format!("Couldn’t read {name}: {e}"))?;
    let kept = link.send(&path(id, "attachments"), mime, bytes).map_err(|e| e.message)?;
    kept["path"].as_str().map(str::to_string).ok_or_else(|| format!("{name} didn’t arrive. Try again."))
}

/// A file Bro takes as an attachment, by its name.
pub fn kind_of(file: &Path) -> Option<&'static str> {
    Some(match file.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" | "jfif" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "m4v" => "video/x-m4v",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "ogv" => "video/ogg",
        "avi" => "video/x-msvideo",
        "3gp" => "video/3gpp",
        "mpeg" | "mpg" => "video/mpeg",
        _ => return None,
    })
}

/// Which of `words` are files or folders there, as that computer spells them. None: it couldn't be asked.
pub fn resolve(link: &Link, id: &str, words: &[String]) -> Option<Vec<(String, Option<PathBuf>)>> {
    let said = link.call("POST", &path(id, "links/resolve"), Some(&json!({ "candidates": words }))).ok()?;
    let found: std::collections::HashMap<&str, &str> = said["results"].as_array()?.iter()
        .filter_map(|r| (r["exists"] == true).then_some((r["path"].as_str()?, r["resolved"].as_str()?)))
        .collect();
    Some(words.iter().map(|w| (w.clone(), found.get(w.as_str()).map(PathBuf::from))).collect())
}

/// What a path on another computer ends in, whichever way it writes its paths.
pub fn leaf(path: &str) -> &str {
    let cut = path.trim_end_matches(['/', '\\']);
    cut.rsplit(['/', '\\']).next().filter(|s| !s.is_empty()).unwrap_or(path)
}

/// The commands `id`'s agent takes there.
pub fn commands(link: &Link, id: &str) -> Option<Vec<crate::focus::Command>> {
    let said = link.call("GET", &path(id, "commands"), None).ok()?;
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
    Some(said["commands"].as_array()?.iter()
        .filter_map(|c| Some(crate::focus::Command { name: text(&c["name"])?, hint: text(&c["argumentHint"]), detail: text(&c["description"]) }))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_ends_the_same_way_however_its_computer_writes_it() {
        assert_eq!(leaf(r"C:\Users\front desk\claims\"), "claims");
        assert_eq!(leaf("/home/ana/site"), "site");
        assert_eq!(leaf("F:"), "F:");
        assert_eq!(leaf("/"), "/");
    }

    #[test]
    fn controls_are_read_as_the_other_computer_writes_them() {
        let said = json!({
            "model": "claude-opus-5-6", "effort": "high", "catalogState": null, "defaultModel": null,
            "models": [{ "id": "opus", "name": "Opus 5.6", "detail": null }, { "id": "", "name": "?" }],
            "levels": [{ "id": "low", "detail": "Quick" }, { "id": "high", "detail": null }], "defaultLevel": "high", "pending": false,
        });
        let c = Controls::read(&said);
        assert_eq!((c.model.as_deref(), c.effort.as_deref(), c.default_level.as_deref()), (Some("claude-opus-5-6"), Some("high"), Some("high")));
        assert_eq!(c.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["opus"]);
        assert_eq!(c.levels.len(), 2);
    }

    #[test]
    fn an_answer_is_asked_for_once_and_kept_while_it_is_asked_again() {
        let mut a = Asked::default();
        assert!(a.begin(AGAIN) && !a.begin(AGAIN), "one at a time");
        a.end(Some(1));
        assert!(!a.begin(AGAIN) && a.begin(Duration::ZERO));
        a.end(None);
        assert_eq!(a.got, Some(1));
    }

    #[test]
    fn only_pictures_and_videos_cross_as_attachments() {
        assert_eq!(kind_of(Path::new("a/Shot 1.PNG")), Some("image/png"));
        assert_eq!(kind_of(Path::new("clip.mov")), Some("video/quicktime"));
        assert_eq!(kind_of(Path::new("notes.md")), None);
        assert_eq!(kind_of(Path::new("Makefile")), None);
    }
}
