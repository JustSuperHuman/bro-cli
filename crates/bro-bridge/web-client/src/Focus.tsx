import { isValidElement, memo, useEffect, useLayoutEffect, useReducer, useRef, useState } from "react";
import Markdown from "react-markdown";
import gfm from "remark-gfm";
import {
  ArrowDown,
  ArrowUp,
  AtSign,
  Check,
  ChevronRight,
  Copy,
  LoaderCircle,
  Paperclip,
  RefreshCw,
  Slash,
  Square,
  SquareTerminal,
  X,
} from "lucide-react";
import { get, message, send, sessionPath, upload, useQuery } from "./bridge";
import {
  leaf,
  mood,
  note,
  stepsSummary,
  thinking,
  type Controls,
  type Conversation,
  type Input,
  type Item,
  type Prompt,
  type Session,
  type Timer,
} from "./model";
import type { Memory } from "./Pane";
import type { Target } from "./Files";
import { Agent, ErrorLine, IconButton, Source, useClock } from "./ui";

type Files = (target: Target) => void;
type Props = {
  s: Session;
  memory: Memory;
  search?: string;
  online: boolean;
  files: Files;
  openTerminal: () => void;
  branch: (v?: string) => void;
};

function Code({ children }: { children?: React.ReactNode }) {
  const code = isValidElement<{ className?: string; children?: string }>(children)
    ? children.props
    : undefined;
  const language = code?.className?.match(/language-([\w-]+)/)?.[1];
  const ref = useRef<HTMLPreElement>(null);
  const [state, setState] = useState("");
  return (
    <div className="code-block">
      <IconButton
        title={state || "Copy code"}
        onClick={async () => {
          try {
            await navigator.clipboard.writeText(ref.current?.innerText || "");
            setState("Copied");
          } catch {
            const range = document.createRange();
            range.selectNodeContents(ref.current!);
            getSelection()?.removeAllRanges();
            getSelection()?.addRange(range);
            setState("Press Ctrl+C to copy");
          }
          setTimeout(() => setState(""), 2000);
        }}
      >
        {state === "Copied" ? <Check /> : state || <Copy />}
      </IconButton>
      <pre ref={ref}>
        {language && typeof code?.children === "string" ? (
          <Source text={code.children} language={language} />
        ) : (
          children
        )}
      </pre>
    </div>
  );
}

export const Reply = memo(
  function Reply({ text, files }: { text: string; files?: Files }) {
    return (
      <div className="markdown">
        <Markdown
          remarkPlugins={[gfm]}
          skipHtml
          urlTransform={(url) => url}
          components={{
            pre: Code,
            img: ({ alt, src }) =>
              typeof src === "string" && files && !/^[a-z]+:\/\//i.test(src) ? (
                <button className="link" onClick={() => files({ path: src })}>
                  {alt || leaf(src)}
                </button>
              ) : (
                <span>{alt}</span>
              ),
            a: ({ href, children }) => {
              if (!href) return <>{children}</>;
              if (/^https?:\/\//i.test(href))
                return (
                  <a href={href} target="_blank" rel="noreferrer">
                    {children}
                  </a>
                );
              if (!files || /^[a-z]{2,}:/i.test(href)) return <>{children}</>;
              let path = href;
              try {
                path = decodeURIComponent(href);
              } catch {
                /* display the literal path */
              }
              const line = path.match(/(?:#L|:)(\d+)(?::\d+)?$/);
              return (
                <button
                  className="link"
                  title={path}
                  onClick={() =>
                    files({
                      path: line ? path.slice(0, line.index) : path,
                      line: line ? +line[1] : undefined,
                    })
                  }
                >
                  {children}
                </button>
              );
            },
            table: ({ children }) => (
              <div className="table scroll">
                <table>{children}</table>
              </div>
            ),
          }}
        >
          {text}
        </Markdown>
      </div>
    );
  },
  (a, b) => a.text === b.text && !!a.files === !!b.files,
);

function time(ms?: number) {
  return ms ? new Date(ms).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" }) : "";
}
function Turn({
  item: i,
  files,
  agent,
  expanded,
  working,
}: {
  item: Item;
  files: Files;
  agent?: string;
  expanded: boolean;
  working: boolean;
}) {
  if (i.kind === "note") return <div className={"note " + i.note}>{note(i)}</div>;
  if (i.kind === "you")
    return (
      <div className="you">
        <div>
          {i.text}
          {i.pictures?.map((path, k) => (
            <button key={k} className="link" onClick={() => files({ path })}>
              <Paperclip />
              {leaf(path)}
            </button>
          ))}
          {!!i.images && !i.pictures?.length && (
            <small>
              {" "}
              {i.images} {i.images === 1 ? "image" : "images"}
            </small>
          )}
        </div>
        <time>{time(i.at)}</time>
      </div>
    );
  if (i.kind === "said")
    return (
      <div className="said">
        <Agent agent={agent} />
        <Reply text={i.text} files={files} />
      </div>
    );
  return (
    <details className="steps" open={expanded || undefined}>
      <summary>
        <ChevronRight />
        {stepsSummary(i.steps, working)}
      </summary>
      {i.steps.map((step) => (
        <div className={"step " + step.state} key={step.id}>
          {step.state === "running" ? (
            <LoaderCircle className="spin" />
          ) : step.state === "failed" ? (
            <X />
          ) : (
            <Check />
          )}
          <div>
            <b>{step.label}</b> {!!step.added && <span className="done">+{step.added}</span>}{" "}
            {!!step.removed && <span className="danger">−{step.removed}</span>}
            {step.detail &&
              (["read", "edit", "create"].includes(step.kind) ? (
                <button className="link" onClick={() => files({ path: step.detail, line: step.line })}>
                  {step.detail}
                </button>
              ) : (
                <pre>{step.detail}</pre>
              ))}
          </div>
        </div>
      ))}
    </details>
  );
}

function Choice({
  prompt,
  timer,
  answer,
  openTerminal,
}: {
  prompt: Prompt;
  timer?: Timer;
  answer: (action: string, optionId?: string, text?: string) => Promise<void>;
  openTerminal: () => void;
}) {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const left = useClock(timer);
  async function act(action: string, option?: string) {
    if (busy) return;
    setBusy(true);
    try {
      await answer(action, option, text);
    } finally {
      setBusy(false);
    }
  }
  return (
    <div className="choice scroll">
      {left && (
        <div className={"countdown " + (left.paused ? "paused" : "")}>
          {left.paused ? "Paused at " : "Claude decides in "}
          <time>{left.text}</time>
          {left.paused && " while you answer"}
          <span className="bar">
            <span style={{ width: left.share * 100 + "%" }} />
          </span>
        </div>
      )}
      <h3>{prompt.question || prompt.title}</h3>
      {prompt.details?.map((t, i) => (
        <p key={i}>{t}</p>
      ))}
      {prompt.options.map((o) => (
        <button
          className="secondary"
          key={o.id}
          disabled={busy || o.disabled}
          onClick={() => act("select", o.id)}
        >
          <span>
            {o.label}
            {o.description && <small>{o.description}</small>}
          </span>
          <ChevronRight />
        </button>
      ))}
      {prompt.textInput && (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void act("text");
          }}
          className="row"
        >
          <input value={text} onChange={(e) => setText(e.target.value)} placeholder="Your answer" />
          <button className="primary" disabled={busy || !text.trim()}>
            Submit
          </button>
        </form>
      )}
      <div className="row">
        {prompt.cancel && (
          <button disabled={busy} onClick={() => act("cancel")}>
            Cancel
          </button>
        )}
        <button className="push" onClick={openTerminal}>
          <SquareTerminal />
          Open terminal
        </button>
      </div>
    </div>
  );
}

function Selector({ path, conversation }: { path: string; conversation?: Conversation }) {
  const [controls, setControls] = useState<Controls>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  async function update(kind?: "model" | "thinking", value?: string) {
    setBusy(true);
    try {
      setControls(
        kind
          ? await send<Controls>(path + "/focus-controls", { kind, value })
          : await get<Controls>(path + "/focus-controls?refresh=true"),
      );
      setError(undefined);
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  }
  useEffect(() => {
    const ac = new AbortController();
    get<Controls>(path + "/focus-controls", ac.signal)
      .then(setControls)
      .catch(() => {});
    return () => ac.abort();
  }, [path, conversation?.model, conversation?.effort]);
  const model = controls?.model || conversation?.model || controls?.defaultModel;
  const effort = controls?.effort || conversation?.effort || controls?.defaultLevel;
  return (
    <>
      <select
        title={error || "Model"}
        aria-label="Model"
        value={model || ""}
        disabled={busy || !controls?.models.length}
        onChange={(e) => update("model", e.target.value)}
      >
        {!controls?.models.some((m) => m.id === model) && (
          <option value={model || ""}>{model || "Model"}</option>
        )}
        {controls?.models.map((m) => (
          <option key={m.id} value={m.id}>
            {m.name}
          </option>
        ))}
      </select>
      <select
        title="Thinking"
        aria-label="Thinking"
        value={effort || ""}
        disabled={busy || !controls?.levels.length}
        onChange={(e) => update("thinking", e.target.value)}
      >
        {!controls?.levels.some((l) => l.id === effort) && (
          <option value={effort || ""}>{effort || "Thinking"}</option>
        )}
        {controls?.levels.map((l) => (
          <option key={l.id} value={l.id}>
            {l.id}
          </option>
        ))}
      </select>
      <IconButton title={error || "Refresh models"} disabled={busy} onClick={() => update()}>
        <RefreshCw className={(busy ? "spin " : "") + (error ? "danger" : "")} />
      </IconButton>
      {controls?.pending && <small>Queued</small>}
      {error && (
        <span role="alert" className="control-error">
          {error}
        </span>
      )}
    </>
  );
}

export function Focus({ s, memory: m, search, online, files, openTerminal, branch }: Props) {
  const [, redraw] = useReducer((n) => n + 1, 0);
  const [conversation, setConversation] = useState<Conversation>();
  const [context, setContext] = useState<Input>();
  const [error, setError] = useState<string>();
  const [readError, setReadError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [refresh, reload] = useReducer((n) => n + 1, 0);
  const [limit, setLimit] = useState(80);
  const [below, setBelow] = useState(false);
  const bottom = useRef(true);
  const body = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  const pick = useRef<HTMLInputElement>(null);
  const history = useRef(0);
  const path = sessionPath(s.id);
  const count = search ? 400 : limit;
  const working =
    s.status === "running" && mood(s) !== "blocked" && (mood(s) === "working" || !!context?.busy);
  const prompt = context?.prompt;
  const running = s.status === "running";
  const command = m.text.match(/^\/([^\s]*)$/);
  const mention = m.text.match(/(?:^|\s)@([^\s]*)$/);
  const commands = useQuery<{ commands: { name: string; description?: string }[] }>(
    command ? path + "/commands" : undefined,
  );
  const hits = useQuery<{ files: { path: string }[] }>(
    mention ? path + "/files?limit=7&q=" + encodeURIComponent(mention[1]) : undefined,
    0,
    150,
  );
  const query = search?.toLowerCase();
  const items =
    conversation?.items?.filter(
      (i) =>
        !query ||
        i.text?.toLowerCase().includes(query) ||
        i.steps?.some((step) => (step.label + " " + step.detail).toLowerCase().includes(query)),
    ) || [];
  const background = [
    ...(conversation?.subagents || []),
    ...(conversation?.tasks || []).filter((t) => !t.expiresAt || t.expiresAt > Date.now()),
  ].filter((t) => t.state === "running");
  const sendable = !!m.text.trim() || !!m.attachments.length;
  const available = online && running && !busy;
  useEffect(() => {
    if (!online) return;
    let timer: number,
      rev = "";
    const ac = new AbortController();
    const poll = async () => {
      if (!document.hidden || !rev) {
        try {
          const [next, ctx] = await Promise.all([
            get<Conversation>(
              path + "/conversation?limit=" + count + (rev ? "&since=" + encodeURIComponent(rev) : ""),
              ac.signal,
            ),
            get<Input>(path + "/input-context", ac.signal),
          ]);
          if (ac.signal.aborted) return;
          setReadError(undefined);
          if (!next.unchanged) {
            rev = next.rev;
            setConversation(next);
            branch(next.branch);
            const norm = (text: string) => text.replace(/\s+/g, " ").trim();
            m.sent = m.sent.filter((sent) => {
              const start = sent.after ? next.items.findIndex((i) => i.key === sent.after) : -1;
              return (
                Date.now() - sent.at < 900000 &&
                !next.items
                  .slice(start + 1)
                  .some(
                    (i) =>
                      i.kind === "you" &&
                      (norm(i.text).includes(norm(sent.match)) || norm(i.text).includes(norm(sent.text))),
                  )
              );
            });
          }
          setContext(ctx);
        } catch (e) {
          if (!ac.signal.aborted) setReadError(message(e));
        }
      }
      if (!ac.signal.aborted)
        timer = window.setTimeout(poll, document.hidden ? 6000 : running ? 1250 : 10000);
    };
    void poll();
    return () => {
      ac.abort();
      clearTimeout(timer);
    };
  }, [path, online, count, refresh, running, m]);
  useLayoutEffect(() => {
    const el = body.current;
    if (el && bottom.current) el.scrollTop = el.scrollHeight;
  }, [conversation, m.sent.length, prompt?.id]);
  useLayoutEffect(() => {
    const el = input.current;
    if (el) {
      el.style.height = "auto";
      el.style.height = Math.min(180, el.scrollHeight) + "px";
    }
  }, [m.text, prompt]);
  function edit(value: string) {
    m.text = value;
    redraw();
  }
  function attach(list: FileList | null) {
    if (!list) return;
    m.attachments.push(...Array.from(list));
    redraw();
  }
  async function answer(action: string, optionId?: string, text?: string) {
    try {
      await send(path + "/prompt-response", { promptId: prompt?.id, action, optionId, text });
      setError(undefined);
    } catch (e) {
      setError(message(e));
    } finally {
      reload();
    }
  }
  async function submit() {
    if (!available || !sendable || prompt) return;
    setBusy(true);
    setError(undefined);
    try {
      const attachments: string[] = [];
      for (const file of m.attachments) attachments.push('"' + (await upload(s.id, file)).path + '"');
      const text = [m.text.trim(), ...attachments].filter(Boolean).join(" ");
      const ctx = await get<Input>(path + "/input-context");
      setContext(ctx);
      if (ctx.prompt) return;
      const result = await send<{ text?: string }>(path + "/compose", {
        text,
        expandQuips: true,
        guardPrompt: true,
      });
      if (m.text) m.history.unshift(m.text);
      m.sent.push({
        text: m.text.trim() || text,
        match: result.text || text,
        at: Date.now(),
        queued: ctx.busy,
        after: conversation?.items.at(-1)?.key,
      });
      history.current = 0;
      m.attachments = [];
      edit("");
      bottom.current = true;
      reload();
      requestAnimationFrame(() => input.current?.focus());
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  }
  function stop() {
    if (!available || prompt) return;
    void send(path + "/write", { data: "\x1b" })
      .then(reload)
      .catch((e) => setError(message(e)));
  }
  return (
    <>
      <div
        className="conversation scroll"
        ref={body}
        onScroll={(e) => {
          const el = e.currentTarget;
          bottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 55;
          setBelow(!bottom.current);
        }}
      >
        <div className="thread">
          {conversation && conversation.total > count && (
            <button className="earlier" onClick={() => setLimit(count + 80)}>
              Show earlier messages
            </button>
          )}
          {!items.length && (
            <div className="blank">
              <Agent agent={s.agent} />
              <h3>
                {query
                  ? "No matching messages"
                  : !conversation
                    ? "Opening chat…"
                    : !running
                      ? "No messages"
                      : conversation.ready
                        ? "Start the conversation"
                        : "Waiting for the conversation"}
              </h3>
              {!query && (
                <button onClick={openTerminal}>
                  <SquareTerminal />
                  Open terminal
                </button>
              )}
            </div>
          )}
          {items.map((i) => (
            <Turn key={i.key} item={i} files={files} agent={s.agent} expanded={!!query} working={working} />
          ))}
          {!query &&
            m.sent.map((sent) => (
              <div className="you" key={sent.at}>
                <div>{sent.text}</div>
                <time>{sent.queued ? "Queued · waiting for the agent" : "Waiting for the agent…"}</time>
              </div>
            ))}
          {working && !prompt && !query && !items.at(-1)?.steps?.some((step) => step.state === "running") && (
            <p className="thinking">
              <LoaderCircle className="spin" />
              {thinking(conversation, s.attention?.since)}
            </p>
          )}
        </div>
      </div>
      <div className="reply-area">
        {below && (
          <IconButton
            title="Jump to latest"
            className="latest"
            onClick={() => body.current?.scrollTo(0, body.current.scrollHeight)}
          >
            <ArrowDown />
          </IconButton>
        )}
        <ErrorLine error={error || readError} />
        {background.length > 0 && (
          <div className="background">
            {background.map((t, i) => (
              <span key={i}>
                <LoaderCircle className="spin" />
                {t.title}
              </span>
            ))}
          </div>
        )}
        {context?.limit && <p className="blocked">{context.limit.title}</p>}
        {running &&
          (prompt ? (
            <Choice
              key={prompt.id}
              prompt={prompt}
              timer={s.attention?.timer}
              answer={answer}
              openTerminal={openTerminal}
            />
          ) : (
            <div className="composer">
              {(command || mention) && (
                <div className="suggestions pop">
                  {command &&
                    commands.data?.commands
                      .filter((c) => c.name.toLowerCase().includes(command[1].toLowerCase()))
                      .slice(0, 9)
                      .map((c) => (
                        <button
                          key={c.name}
                          onClick={() => {
                            edit("/" + c.name + " ");
                            input.current?.focus();
                          }}
                        >
                          /{c.name}
                          <small className="clip">{c.description}</small>
                        </button>
                      ))}
                  {mention &&
                    hits.data?.files.map((f) => (
                      <button
                        key={f.path}
                        onClick={() => {
                          edit(m.text.slice(0, m.text.lastIndexOf("@")) + "@" + f.path + " ");
                          input.current?.focus();
                        }}
                      >
                        {f.path}
                      </button>
                    ))}
                </div>
              )}
              {!!m.attachments.length && (
                <div className="attachments">
                  {m.attachments.map((f, i) => (
                    <button
                      key={i}
                      disabled={busy}
                      title="Remove attachment"
                      onClick={() => {
                        m.attachments.splice(i, 1);
                        redraw();
                      }}
                    >
                      {f.name}
                      <X />
                    </button>
                  ))}
                </div>
              )}
              <textarea
                ref={input}
                rows={1}
                value={m.text}
                disabled={busy}
                placeholder={"Message " + (s.agent === "claude" ? "Claude" : "Codex") + "…"}
                aria-label="Message"
                onChange={(e) => {
                  edit(e.target.value);
                  history.current = 0;
                }}
                onPaste={(e) => {
                  if (e.clipboardData.files.length) {
                    e.preventDefault();
                    attach(e.clipboardData.files);
                  }
                }}
                onKeyDown={(e) => {
                  if (e.nativeEvent.isComposing) return;
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    void submit();
                  } else if (
                    e.key === "ArrowUp" &&
                    (!m.text || history.current) &&
                    m.history[history.current] !== undefined
                  ) {
                    e.preventDefault();
                    edit(m.history[history.current++]);
                  } else if (e.key === "ArrowDown" && history.current) {
                    e.preventDefault();
                    edit(m.history[--history.current - 1] || "");
                  } else if (e.key === "Escape" && !sendable && working) stop();
                }}
              />
              <div className="compose-tools">
                <input
                  hidden
                  type="file"
                  accept="image/*,video/*"
                  multiple
                  ref={pick}
                  onChange={(e) => {
                    attach(e.target.files);
                    e.target.value = "";
                  }}
                />
                <IconButton
                  title="Attach images or videos"
                  disabled={busy}
                  onClick={() => pick.current?.click()}
                >
                  <Paperclip />
                </IconButton>
                <IconButton
                  title="Mention a file"
                  disabled={busy}
                  onClick={() => {
                    edit(m.text + (m.text ? " @" : "@"));
                    input.current?.focus();
                  }}
                >
                  <AtSign />
                </IconButton>
                {!m.text && (
                  <IconButton
                    title="Commands"
                    disabled={busy}
                    onClick={() => {
                      edit("/");
                      input.current?.focus();
                    }}
                  >
                    <Slash />
                  </IconButton>
                )}
                <Selector path={path} conversation={conversation} />
                {working && !sendable ? (
                  <IconButton title="Stop" className="push stop" disabled={!available} onClick={stop}>
                    <Square fill="currentColor" />
                  </IconButton>
                ) : (
                  <IconButton
                    title="Send"
                    className="push primary"
                    disabled={!available || !sendable}
                    onClick={submit}
                  >
                    {busy ? <LoaderCircle className="spin" /> : <ArrowUp />}
                  </IconButton>
                )}
              </div>
            </div>
          ))}
      </div>
    </>
  );
}
