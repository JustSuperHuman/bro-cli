//! A link to a real bridge, through a stand-in for the account server whose lines can be cut.
use super::*;
use crate::{Bridge, BridgeCommand, BridgeConfig, SessionMeta, StartOptions};
use axum::Router;
use axum::extract::Path as UrlPath;
use axum::routing::post;

use std::time::Instant;

const COMPUTER: &str = "0eaa740a-6561-4d8a-b72c-44b8b610708f";

struct There {
    bridge: Bridge,
    asked: Arc<Mutex<Vec<String>>>,
    lines: Arc<Mutex<Vec<tokio::task::AbortHandle>>>,
    stored: jsh::Stored,
    root: tempfile::TempDir,
    _runtime: tokio::runtime::Runtime,
}

impl Drop for There {
    fn drop(&mut self) {
        self.bridge.shutdown();
    }
}

async fn relay(UrlPath(id): UrlPath<String>) -> axum::Json<Value> {
    axum::Json(json!({ "ticket": "t", "expiresAt": bro_core::util::now_ms() + 86_400_000, "path": format!("/api/justconnect/v1/computers/{id}/bridge") }))
}

impl There {
    fn start() -> There {
        let root = tempfile::tempdir().unwrap();
        let asked = Arc::new(Mutex::new(vec![]));
        let heard = asked.clone();
        let on_command = move |command: BridgeCommand| {
            let line = match command {
                BridgeCommand::Input { id, data } => format!("input {id} {}", String::from_utf8_lossy(&data)),
                BridgeCommand::Resize { id, cols, rows } => format!("resize {id} {cols}x{rows}"),
                BridgeCommand::Kill { id } => format!("kill {id}"),
                BridgeCommand::Rename { id, title } => format!("rename {id} {title}"),
                _ => return,
            };
            heard.lock().push(line);
        };
        let config = BridgeConfig { port: 0, automatic_port: false, bind: "127.0.0.1".into(), data_root: root.path().join("bridge"), web_interface: true };
        let bridge = Bridge::start_with(config, StartOptions { import_legacy_token: false }, Box::new(on_command)).unwrap();
        let lines: Arc<Mutex<Vec<tokio::task::AbortHandle>>> = Arc::default();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let app = Router::new()
            .route("/api/justconnect/v1/computers/{id}/relay", post(relay))
            .nest(&format!("/api/justconnect/v1/computers/{COMPUTER}/bridge"), crate::server::router(bridge.state().clone()));
        let kept = lines.clone();
        let origin = runtime.block_on(async move {
            let inside = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let to = inside.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(inside, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await });
            let door = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", door.local_addr().unwrap());
            tokio::spawn(async move {
                while let Ok((mut here, _)) = door.accept().await {
                    let line = tokio::spawn(async move {
                        let mut there = tokio::net::TcpStream::connect(to).await.unwrap();
                        let _ = tokio::io::copy_bidirectional(&mut here, &mut there).await;
                    });
                    kept.lock().push(line.abort_handle());
                }
            });
            origin
        });
        There { bridge, asked, lines, stored: jsh::Stored { token: "jsh_user_test".into(), origin, saved_at: 0 }, root, _runtime: runtime }
    }

    fn session(&self, id: &str) {
        self.bridge.register(SessionMeta { id: id.into(), title: format!("{id} title"), shell: "pwsh".into(), args: vec![], cwd: Some(self.root.path().into()), project: None, pid: Some(42), cols: 100, rows: 30, agent: Some("claude".into()), kind: None });
    }

    fn open(&self) -> (Link, Arc<Mutex<Vec<News>>>) {
        let news = Arc::new(Mutex::new(vec![]));
        let heard = news.clone();
        let link = Link::open(&self.stored, COMPUTER).unwrap();
        link.listen(move |n| heard.lock().push(n));
        (link, news)
    }

    /// Every line through the account drops.
    fn cut(&self) {
        for line in self.lines.lock().drain(..) {
            line.abort();
        }
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let by = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < by, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A terminal's output and sizes as its reader hears them.
#[derive(Default, Clone)]
struct Heard(Arc<Mutex<(String, Vec<(u16, u16)>, bool)>>);

impl Heard {
    fn listen(pty: &mut Pty) -> Heard {
        let me = Heard::default();
        let (sizes, out) = (me.clone(), me.clone());
        let mut reader = pty.reader(move |rows, cols| sizes.0.lock().1.push((rows, cols))).unwrap();
        std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                out.0.lock().0.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
            out.0.lock().2 = true;
        });
        me
    }

    fn has(&self, text: &str) -> bool {
        self.0.lock().0.contains(text)
    }
}

#[test]
fn a_terminal_there_reads_types_and_sizes_like_one_here() {
    let there = There::start();
    there.session("s1");
    there.bridge.output("s1", b"\x1b[32mready\x1b[m\r\n");
    let (link, news) = there.open();
    let world = link.world();
    assert_eq!((world.sessions.len(), world.sessions[0].title.as_str()), (1, "s1 title"));
    assert!(world.profiles.iter().any(|p| p.id == "claude"));
    until("the line is up", || link.up());

    let mut pty = link.attach("s1");
    let heard = Heard::listen(&mut pty);
    until("its screen", || heard.has("ready"));
    assert!(heard.0.lock().0.starts_with("\x1bc"), "the picture starts from a clean screen");
    assert_eq!(heard.0.lock().1, [(30, 100)]);
    there.bridge.output("s1", b"more");
    until("what it prints next", || heard.has("more"));

    // keys, with a character that arrives in two pieces
    let mut keys = pty.writer();
    keys.write_all("ls é".as_bytes().split_at(4).0).unwrap();
    keys.write_all("ls é".as_bytes().split_at(4).1).unwrap();
    until("the keys", || there.asked.lock().concat().contains('é'));
    assert!(!there.asked.lock().concat().contains('\u{FFFD}'));

    // a size asked for, and one it takes there, in its place among the output
    pty.resize(40, 120);
    until("the size asked for", || there.asked.lock().iter().any(|a| a == "resize s1 120x40"));
    there.bridge.resize("s1", 90, 20);
    until("the size it took", || heard.0.lock().1.last() == Some(&(20, 90)));

    link.rename("s1", "Mine");
    until("the name", || there.asked.lock().iter().any(|a| a == "rename s1 Mine"));
    there.bridge.title("s1", "Mine");
    until("the list has it", || link.world().sessions[0].title == "Mine");
    assert!(news.lock().contains(&News::World));
}

#[test]
fn a_line_that_drops_comes_back_with_the_screen_as_it_is_now() {
    let there = There::start();
    there.session("s1");
    let (link, news) = there.open();
    let mut pty = link.attach("s1");
    let heard = Heard::listen(&mut pty);
    until("its screen", || !heard.0.lock().0.is_empty());
    let mut keys = pty.writer();
    there.cut();
    until("the line is down", || !link.up());
    keys.write_all(b"lost").unwrap();
    there.bridge.output("s1", b"while you were gone");
    until("the line is back", || link.up());
    until("what was missed", || heard.has("while you were gone"));
    keys.write_all(b"here").unwrap();
    until("keys go again", || there.asked.lock().iter().any(|a| a == "input s1 here"));
    assert!(!there.asked.lock().iter().any(|a| a.contains("lost")), "a key landed after the line came back");
    assert!(!heard.0.lock().2, "the terminal read as ended");
    assert!(news.lock().iter().any(|n| matches!(n, News::Down(_))));
}

#[test]
fn leaving_ends_nothing_there_and_only_kill_does() {
    let there = There::start();
    there.session("s1");
    there.session("s2");
    let (link, _) = there.open();
    let mut pty = link.attach("s1");
    let heard = Heard::listen(&mut pty);
    until("its screen", || !heard.0.lock().0.is_empty());

    // resting: nothing is watched there, and the list goes on
    link.rest(true);
    std::thread::sleep(Duration::from_millis(200));
    there.bridge.output("s1", b"unseen");
    there.session("s3");
    until("the list", || link.world().sessions.len() == 3);
    assert!(!heard.has("unseen"));
    link.rest(false);
    until("the screen as it is now", || heard.has("unseen"));

    link.kill("s2");
    until("the one asked for", || there.asked.lock().iter().any(|a| a == "kill s2"));
    drop(pty);
    until("its reader ends", || heard.0.lock().2);
    drop(link);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(there.asked.lock().iter().filter(|a| a.starts_with("kill")).count(), 1, "{:?}", there.asked.lock());
}

#[test]
fn requests_answer_or_say_why_not() {
    let there = There::start();
    there.session("s1");
    let (link, _) = there.open();
    assert_eq!(link.call("GET", "/api/health", None).unwrap()["ok"], true);
    let refused = link.call("GET", "/api/sessions/nope/conversation", None).unwrap_err();
    assert_eq!((refused.status, refused.message.as_str()), (404, "Unknown terminal session."));

    let picture = there.root.path().join("a b.png");
    std::fs::write(&picture, b"\x89PNG\r\n\x1a\n and the rest").unwrap();
    let here = tempfile::tempdir().unwrap();
    let to = here.path().join("a.png");
    let path = format!("/api/sessions/s1/raw?path={}", escape(&picture.to_string_lossy()));
    link.fetch(&path, &to, 1024).unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), std::fs::read(&picture).unwrap());
    let small = here.path().join("b.png");
    assert_eq!(link.fetch(&path, &small, 4).unwrap_err().status, 413);
    assert_eq!(std::fs::read_dir(here.path()).unwrap().count(), 1, "part of a file was left");
}

#[test]
fn a_conversation_arrives_as_it_was_written() {
    use bro_core::Harness;
    use bro_core::sessions::conversation::{Conversation, Item};
    let mut c = Conversation::new(Harness::Claude);
    let say = |c: &mut Conversation, v: Value| assert!(c.ingest(&v), "{v}");
    say(&mut c, json!({"type":"user","timestamp":"2026-10-02T10:00:00Z","cwd":"C:\\work","gitBranch":"main","version":"2.1.312","message":{"role":"user","content":"Fix the hero"}}));
    say(&mut c, json!({"type":"assistant","timestamp":"2026-10-02T10:00:02Z","message":{"id":"m1","model":"claude-opus-5-5","content":[{"type":"text","text":"On it."}]}}));
    say(&mut c, json!({"type":"assistant","timestamp":"2026-10-02T10:00:03Z","message":{"id":"m2","content":[{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"C:\\work\\a.rs","old_string":"a","new_string":"b\nc"}}]}}));
    let mut talk = Talk::default();
    assert!(talk.take(&crate::conversation::to_json("7", &c, 150)));
    let got = talk.conversation().unwrap();
    assert_eq!((talk.rev.as_str(), talk.total), ("7", c.items.len()));
    assert_eq!(got.items, c.items);
    assert_eq!((&got.model, &got.cwd, &got.branch, &got.version), (&c.model, &c.cwd, &c.branch, &c.version));

    // the edit finishes and the agent speaks: what was said before is the same items, not copies
    say(&mut c, json!({"type":"user","timestamp":"2026-10-02T10:00:04Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}));
    say(&mut c, json!({"type":"assistant","timestamp":"2026-10-02T10:00:05Z","message":{"id":"m3","content":[{"type":"text","text":"Done."}]}}));
    assert!(talk.take(&crate::conversation::to_json("8", &c, 150)));
    let next = talk.conversation().unwrap();
    assert_eq!(next.items, c.items);
    assert!(next.revision > got.revision);
    assert!(Arc::ptr_eq(&next.items[0], &got.items[0]) && Arc::ptr_eq(&next.items[1], &got.items[1]));
    assert!(matches!(next.items.last().unwrap().as_ref(), Item::Said { text, .. } if text == "Done."));
    assert!(!talk.take(&json!({ "rev": "8", "unchanged": true })));

    // cleared there: empty here
    assert!(talk.take(&json!({ "rev": "0", "ready": false, "total": 0, "items": [] })));
    assert!(talk.conversation().is_none());
}

#[test]
fn a_long_conversation_is_read_whole_once_and_then_by_its_end() {
    use bro_core::Harness;
    use bro_core::sessions::conversation::{Conversation, Item, StepState};
    let said = |c: &mut Conversation, n: usize| {
        let at = format!("2026-10-02T{:02}:{:02}:{:02}Z", 10 + n / 3600, n / 60 % 60, n % 60);
        // (words, then a step, then words: neighbours of one kind are one item)
        let did = if n % 2 == 0 { json!({"type":"text","text":format!("part {n}")}) } else { json!({"type":"tool_use","id":format!("t{n}"),"name":"Read","input":{"file_path":format!("C:\\work\\{n}.rs")}}) };
        assert!(c.ingest(&json!({"type":"assistant","timestamp":at,"message":{"id":format!("m{n}"),"content":[did]}})));
    };
    // what the other Bro answers to a question
    let answer = |talk: &Talk, rev: &str, c: &Conversation| {
        let query = talk.query();
        let limit = query.split("limit=").nth(1).unwrap().split('&').next().unwrap().parse().unwrap();
        if !talk.rev.is_empty() && talk.rev == rev { (limit, json!({ "rev": rev, "unchanged": true })) } else { (limit, crate::conversation::to_json(rev, c, limit)) }
    };
    let mut c = Conversation::new(Harness::Claude);
    (0..100).for_each(|n| said(&mut c, n));
    let mut talk = Talk::default();
    let (whole, first) = answer(&talk, "1", &c);
    assert!(whole >= 100 && talk.take(&first));
    let held = talk.conversation().unwrap();
    assert_eq!(held.items, c.items);

    // it goes on: only the end is sent, and it joins what's held
    said(&mut c, 100);
    let (part, next) = answer(&talk, "2", &c);
    assert!(part < 100 && next["items"].as_array().unwrap().len() == part);
    assert!(talk.take(&next));
    let now = talk.conversation().unwrap();
    assert_eq!(now.items, c.items);
    assert!((0..100).all(|i| Arc::ptr_eq(&now.items[i], &held.items[i])), "nothing before it is laid out again");

    // a kind this Bro doesn't know, at the start of a part, doesn't stop it joining
    said(&mut c, 101);
    let (_, mut newer) = answer(&talk, "3", &c);
    newer["items"][0]["kind"] = json!("hologram");
    assert!(talk.take(&newer) && !talk.behind());
    assert_eq!(talk.conversation().unwrap().items.len(), c.items.len());

    // a step as far back as a result still reaches ends
    let slow = c.items.iter().rev().take(60).filter_map(|i| match i.as_ref() { Item::Did { steps } => Some(steps[0].id.clone()), _ => None }).last().unwrap();
    let ended = |c: &Conversation| c.items.iter().any(|i| matches!(i.as_ref(), Item::Did { steps } if steps[0].id == slow && steps[0].state == StepState::Done));
    assert!(!ended(&c) && c.ingest(&json!({"type":"user","timestamp":"2026-10-02T13:00:00Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":slow,"content":"ok"}]}})));
    assert!(talk.take(&answer(&talk, "4", &c).1) && ended(&talk.conversation().unwrap()));
    assert!(!talk.take(&answer(&talk, "4", &c).1), "nothing moved");

    // more was said than a part holds: the rest is asked for at once, and what's shown stays until it's here
    (102..200).for_each(|n| said(&mut c, n));
    assert!(!talk.take(&answer(&talk, "5", &c).1) && talk.behind() && talk.conversation().is_some());
    assert!(talk.take(&answer(&talk, "5", &c).1) && !talk.behind());
    assert_eq!(talk.conversation().unwrap().items, c.items);

    // taken back to an earlier message there
    c.items.truncate(90);
    assert!(talk.take(&crate::conversation::to_json("6", &c, 60)));
    assert_eq!(talk.conversation().unwrap().items, c.items);
}
