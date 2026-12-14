//! One transcription-only Realtime session per composer take.

use crate::{Shared, VoiceEvent, live, transcribe};
use base64::Engine;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::sync::{Arc, atomic::Ordering, mpsc};
use std::time::{Duration, Instant};
use tungstenite::Message;

pub(crate) const RATE: u32 = 24_000;
const URL: &str = "wss://api.openai.com/v1/realtime?intent=transcription";
const MODEL: &str = "gpt-live-transcribe";
const FINAL_TIMEOUT: Duration = Duration::from_secs(20);

enum Command {
    Audio(Vec<u8>),
    Finish,
}

pub(crate) struct Stream {
    commands: mpsc::Sender<Command>,
    result: mpsc::Receiver<Result<String, String>>,
}

impl Stream {
    pub(crate) fn start(shared: Arc<Shared>) -> Option<Self> {
        let key = transcribe::resolve_key(&shared.cfg.api_key_env)?;
        let (commands, incoming) = mpsc::channel();
        let (done, result) = mpsc::channel();
        std::thread::Builder::new()
            .name("bro-dictation-realtime".into())
            .spawn(move || {
                let _ = done.send(session(&shared, &key, incoming));
            })
            .ok()?;
        Some(Self { commands, result })
    }

    pub(crate) fn push(&self, samples: &[i16]) {
        if !samples.is_empty() {
            let _ = self.commands.send(Command::Audio(
                samples.iter().flat_map(|s| s.to_le_bytes()).collect(),
            ));
        }
    }

    pub(crate) fn finish(self, tail: &[i16], shared: &Shared) -> Option<String> {
        self.push(tail);
        self.commands.send(Command::Finish).ok()?;
        let deadline = Instant::now() + FINAL_TIMEOUT;
        while !shared.stopped.load(Ordering::Acquire) && Instant::now() < deadline {
            match self.result.recv_timeout(Duration::from_millis(100)) {
                Ok(result) => return result.ok(),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        None
    }
}

fn session(
    shared: &Shared,
    key: &str,
    incoming: mpsc::Receiver<Command>,
) -> Result<String, String> {
    let mut socket = live::connect(URL, key)?;
    if shared.stopped.load(Ordering::Acquire) {
        return Err("Dictation canceled".into());
    }
    let mut transcription = json!({ "model": MODEL });
    if let Some(language) = &shared.cfg.language {
        transcription["language"] = json!(language);
    }
    send(
        &mut socket,
        json!({
            "type": "session.update",
            "session": {
                "type": "transcription",
                "audio": { "input": {
                    "format": { "type": "audio/pcm", "rate": RATE },
                    "transcription": transcription,
                    "turn_detection": null
                }}
            }
        }),
    )?;
    let ready_by = Instant::now() + Duration::from_secs(5);
    let mut ready = false;
    let mut final_by = None;
    let mut turn = Turn::default();
    while !shared.stopped.load(Ordering::Acquire) {
        let now = Instant::now();
        if !ready && now >= ready_by || final_by.is_some_and(|deadline| now >= deadline) {
            return Err("Realtime transcription timed out".into());
        }
        if ready && final_by.is_none() {
            // Drain a small batch so audio recorded during connection can catch up.
            for _ in 0..8 {
                match incoming.try_recv() {
                    Ok(Command::Audio(bytes)) => send(
                        &mut socket,
                        json!({
                            "type": "input_audio_buffer.append",
                            "audio": base64::engine::general_purpose::STANDARD.encode(bytes),
                        }),
                    )?,
                    Ok(Command::Finish) => {
                        send(&mut socket, json!({ "type": "input_audio_buffer.commit" }))?;
                        final_by = Some(now + FINAL_TIMEOUT);
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        return Err("Dictation canceled".into());
                    }
                }
            }
        }
        let event = match socket.read() {
            Ok(Message::Text(text)) => {
                serde_json::from_str::<Value>(&text).map_err(|e| e.to_string())?
            }
            Ok(Message::Close(_)) => {
                return Err("The realtime transcription connection closed".into());
            }
            Ok(_) => continue,
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) =>
            {
                continue;
            }
            Err(e) => return Err(e.to_string()),
        };
        if event["type"] == "session.updated" || event["type"] == "transcription_session.updated" {
            ready = true;
        }
        match turn.receive(&event)? {
            Some(Transcript::Preview(text)) => shared.emit(VoiceEvent::Partial(text)),
            Some(Transcript::Final(text)) => return Ok(text),
            None => {}
        }
    }
    Err("Dictation canceled".into())
}

fn send(socket: &mut live::Socket, value: Value) -> Result<(), String> {
    socket
        .send(Message::text(value.to_string()))
        .map_err(|e| e.to_string())
}

#[derive(Default)]
struct Turn {
    item: Option<String>,
    pending: HashMap<String, Result<String, String>>,
    preview: String,
}

#[derive(Debug, PartialEq, Eq)]
enum Transcript {
    Preview(String),
    Final(String),
}

impl Turn {
    fn receive(&mut self, event: &Value) -> Result<Option<Transcript>, String> {
        let kind = event["type"].as_str().unwrap_or_default();
        if kind == "error" {
            return Err(event["error"]["message"]
                .as_str()
                .unwrap_or("Realtime transcription failed")
                .into());
        }
        let Some(item) = event["item_id"].as_str() else {
            return Ok(None);
        };
        match kind {
            "input_audio_buffer.committed" => self.item = Some(item.into()),
            "conversation.item.input_audio_transcription.delta" => {
                if self.item.as_deref().is_none_or(|owned| owned == item)
                    && let Some(delta) = event["delta"].as_str()
                {
                    self.preview.push_str(delta);
                    return Ok(Some(Transcript::Preview(self.preview.clone())));
                }
            }
            "conversation.item.input_audio_transcription.completed" => {
                if let Some(text) = event["transcript"].as_str() {
                    self.pending.insert(item.into(), Ok(text.trim().into()));
                }
            }
            "conversation.item.input_audio_transcription.failed" => {
                self.pending
                    .insert(item.into(), Err("Realtime transcription failed".into()));
            }
            _ => {}
        }
        if let Some(result) = self.item.as_ref().and_then(|id| self.pending.remove(id)) {
            return result.map(|text| Some(Transcript::Final(text)));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_deltas_and_matches_the_final_transcript_to_the_commit() {
        let mut turn = Turn::default();
        assert_eq!(turn.receive(&json!({ "type": "conversation.item.input_audio_transcription.delta", "item_id": "take", "delta": "Hello" })).unwrap(), Some(Transcript::Preview("Hello".into())));
        assert_eq!(turn.receive(&json!({ "type": "conversation.item.input_audio_transcription.delta", "item_id": "take", "delta": " world" })).unwrap(), Some(Transcript::Preview("Hello world".into())));
        assert_eq!(turn.receive(&json!({ "type": "conversation.item.input_audio_transcription.completed", "item_id": "take", "transcript": "Hello world." })).unwrap(), None);
        assert_eq!(
            turn.receive(&json!({ "type": "input_audio_buffer.committed", "item_id": "take" }))
                .unwrap(),
            Some(Transcript::Final("Hello world.".into()))
        );
        assert_eq!(turn.receive(&json!({ "type": "conversation.item.input_audio_transcription.completed", "item_id": "other", "transcript": "Wrong take" })).unwrap(), None);
    }

    #[test]
    #[ignore = "requires an OpenAI key and BRO_REALTIME_TEST_PCM with spoken mono PCM16 at 24 kHz"]
    fn streams_synthetic_speech_before_finishing() {
        let path = std::env::var_os("BRO_REALTIME_TEST_PCM").expect("set sample path");
        let pcm = std::fs::read(path).unwrap();
        let samples: Vec<i16> = pcm
            .chunks_exact(2)
            .map(|s| i16::from_le_bytes([s[0], s[1]]))
            .collect();
        let (events, preview) = mpsc::channel();
        let config = crate::VoiceConfig::default();
        let shared = Shared::new(
            config,
            Box::new(move |event| {
                let _ = events.send(event);
            }),
        );
        let stream = Stream::start(shared.clone()).expect("realtime worker");
        for chunk in samples.chunks(RATE as usize / 10) {
            stream.push(chunk);
            std::thread::sleep(Duration::from_millis(100));
        }
        let event = preview
            .recv_timeout(Duration::from_secs(4))
            .expect("live transcript before finishing");
        assert!(matches!(event, VoiceEvent::Partial(text) if !text.trim().is_empty()));
        stream.commands.send(Command::Finish).unwrap();
        let text = stream
            .result
            .recv_timeout(FINAL_TIMEOUT)
            .expect("final transcript")
            .expect("OpenAI transcription");
        assert!(!text.trim().is_empty());
    }
}
