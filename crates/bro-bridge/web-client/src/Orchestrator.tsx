import { useEffect, useRef, useState } from "react";
import { ArrowUp, Settings2, Square, Star, Trash2 } from "lucide-react";
import { get, message, send } from "./bridge";
import type { Orchestrator as Chat } from "./model";
import { Dialog, ErrorLine, IconButton } from "./ui";
import { Reply } from "./Focus";

const path = "/api/orchestrator";
export function Orchestrator({ initial, settings }: { initial: Chat; settings: boolean }) {
  const [chat, setChat] = useState(initial);
  const [text, setText] = useState("");
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [options, setOptions] = useState<"clear" | "model">();
  const [model, setModel] = useState(initial.config.model);
  const [effort, setEffort] = useState(initial.config.reasoning);
  const bottom = useRef(true);
  const panel = useRef<HTMLDivElement>(null);
  const working = chat.state === "running";
  useEffect(() => {
    let timer: number;
    const ac = new AbortController();
    async function load() {
      try {
        const next = await get<Chat>(path, ac.signal);
        if (!ac.signal.aborted) setChat((prev) => (prev.seq > next.seq ? prev : next));
      } catch (e) {
        if (!ac.signal.aborted) setError(message(e));
      }
      if (!ac.signal.aborted) timer = window.setTimeout(load, working ? 950 : 3000);
    }
    void load();
    return () => {
      ac.abort();
      clearTimeout(timer);
    };
  }, [working]);
  useEffect(() => {
    const el = panel.current;
    if (el && bottom.current) el.scrollTop = el.scrollHeight;
  }, [chat.seq]);
  async function act(action: "send" | "stop" | "clear" | "model") {
    setBusy(true);
    setError(undefined);
    try {
      if (action === "model") await send(path + "/config", { model, reasoning: effort }, "PATCH");
      else if (action === "clear") await send(path + "/messages", {}, "DELETE");
      else if (action === "stop") await send(path + "/cancel");
      else {
        await send(path + "/messages", { text });
        setText("");
        bottom.current = true;
      }
      setOptions(undefined);
      setChat(await get<Chat>(path));
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <section className="pane orchestrator">
      <header className="pane-head">
        <Star className="gold" />
        <b>{chat.config.model}</b>
        <small>{working ? "Working" : chat.config.reasoning}</small>
        <div className="tools push">
          {settings && (
            <IconButton
              title="Model settings"
              onClick={() => {
                setModel(chat.config.model);
                setEffort(chat.config.reasoning);
                setOptions("model");
              }}
            >
              <Settings2 />
            </IconButton>
          )}
          <IconButton title="Clear conversation" onClick={() => setOptions("clear")}>
            <Trash2 />
          </IconButton>
        </div>
      </header>
      <div
        className="conversation scroll"
        ref={panel}
        onScroll={(e) => {
          const el = e.currentTarget;
          bottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 50;
        }}
      >
        <div className="thread">
          {!chat.transcript.length && (
            <div className="blank">
              <Star className="gold" />
              <h3>What should Bro work on?</h3>
              <p>Ask about a session or send work to a project.</p>
            </div>
          )}
          {chat.transcript.map((i) =>
            i.role === "user" ? (
              <div className="you" key={i.id}>
                <div>{i.text}</div>
              </div>
            ) : i.role === "tool" ? (
              <details className="steps" key={i.id}>
                <summary>Tool result</summary>
                <pre>{i.text}</pre>
              </details>
            ) : (
              <div className="said" key={i.id}>
                <Star className="gold" />
                <Reply text={i.text} />
              </div>
            ),
          )}
          {working && <p className="thinking">Working…</p>}
        </div>
      </div>
      <div className="reply-area">
        <ErrorLine error={error || chat.error} />
        <div className="composer">
          <textarea
            placeholder="Message the orchestrator…"
            value={text}
            disabled={busy}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing && text.trim()) {
                e.preventDefault();
                void act("send");
              }
            }}
          />
          <div className="compose-tools">
            <small>{chat.queued > 0 ? chat.queued + " queued" : ""}</small>
            {working && (
              <IconButton title="Stop" className="push stop" disabled={busy} onClick={() => act("stop")}>
                <Square />
              </IconButton>
            )}
            {(!working || text.trim()) && (
              <IconButton
                title="Send"
                className="push primary"
                disabled={busy || !text.trim()}
                onClick={() => act("send")}
              >
                <ArrowUp />
              </IconButton>
            )}
          </div>
        </div>
      </div>
      {options && (
        <Dialog
          title={options === "clear" ? "Clear this conversation?" : "Model settings"}
          close={() => setOptions(undefined)}
        >
          {options === "clear" ? (
            <p>This removes the orchestrator’s conversation from Bro on this computer.</p>
          ) : (
            <>
              <label>
                Claude model
                <input value={model} onChange={(e) => setModel(e.target.value)} />
              </label>
              <label>
                Reasoning
                <select value={effort} onChange={(e) => setEffort(e.target.value)}>
                  {["off", "low", "medium", "high"].map((e) => (
                    <option key={e}>{e}</option>
                  ))}
                </select>
              </label>
            </>
          )}
          <ErrorLine error={error} />
          <footer>
            <button onClick={() => setOptions(undefined)}>Cancel</button>
            <button className="primary" disabled={busy} onClick={() => act(options)}>
              {options === "clear" ? "Clear" : "Save"}
            </button>
          </footer>
        </Dialog>
      )}
    </section>
  );
}
