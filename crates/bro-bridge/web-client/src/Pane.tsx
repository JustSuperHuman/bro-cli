import { lazy, Suspense, useEffect, useRef, useState } from "react";
import {
  ArrowDownToLine,
  Ellipsis,
  FileCode2,
  Folder,
  Focus as FocusIcon,
  GitBranch,
  Maximize2,
  Pencil,
  Search,
  SquareTerminal,
  Trash2,
  X,
} from "lucide-react";
import { blob, Bridge, message, send, sessionPath } from "./bridge";
import { Agent, Dialog, ErrorLine, IconButton, Status } from "./ui";
import { focusable, leaf, mood, title, type Session } from "./model";
import { Files, type Target } from "./Files";
import { Focus } from "./Focus";
const Terminal = lazy(() => import("./Terminal"));

export interface Memory {
  text: string;
  attachments: File[];
  history: string[];
  terminal?: boolean;
  sent: { text: string; at: number; queued: boolean; match: string; after?: string }[];
  branch?: string;
}
type Props = {
  s: Session;
  bridge: Bridge;
  memory: Memory;
  grid: boolean;
  online: boolean;
  expand: () => void;
  active: boolean;
  focus: () => void;
};

export function Pane({ s, bridge, memory, grid, online, expand, focus, active }: Props) {
  const [raw, setRaw] = useState(!!memory.terminal);
  const [search, setSearch] = useState<string>();
  const [branch, setBranch] = useState(memory.branch);
  const [menu, setMenu] = useState(false);
  const [dialog, setDialog] = useState<"edit" | "stop" | "files">();
  const [file, setFile] = useState<Target>();
  const [name, setName] = useState("");
  const [error, setError] = useState<string>();
  const root = useRef<HTMLElement>(null);
  const path = sessionPath(s.id);
  const terminal = raw || !focusable(s);
  const running = s.status === "running";
  function change(value: boolean) {
    setRaw((memory.terminal = value));
    setSearch(undefined);
  }
  function files(target?: Target) {
    setFile(target);
    setDialog("files");
  }
  useEffect(() => {
    if (!active) return;
    function key(e: KeyboardEvent) {
      if (document.querySelector("dialog[open]")) return;
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "f") {
        e.preventDefault();
        setSearch("");
        requestAnimationFrame(() =>
          root.current?.querySelector<HTMLInputElement>(".pane-search input")?.focus(),
        );
      }
      if (e.key === "Escape") {
        setSearch(undefined);
        setMenu(false);
      }
    }
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [active]);
  useEffect(() => {
    if (active && !grid && s.attention?.notice?.unread && document.visibilityState === "visible") {
      void send(path + "/seen", { eventId: s.attention.notice.eventId }).catch(() => {});
    }
  }, [path, active, grid, s.attention?.notice?.eventId, s.attention?.notice?.unread]);
  async function submit() {
    try {
      await send(path, { title: name }, dialog === "edit" ? "PATCH" : "DELETE");
      setDialog(undefined);
    } catch (e) {
      setError(message(e));
    }
  }
  async function download() {
    setMenu(false);
    try {
      const link = document.createElement("a");
      link.href = URL.createObjectURL(await blob(path + "/export"));
      link.download = title(s) + ".ansi";
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href), 1000);
    } catch (e) {
      setError(message(e));
    }
  }
  return (
    <section
      ref={root}
      className={"pane " + (active ? "current" : "")}
      onPointerDown={focus}
      onFocus={focus}
      aria-label={title(s)}
    >
      <header className="pane-head">
        <div className="pane-title">
          <b className="clip">
            <Agent {...s} />
            {title(s)}
          </b>
          <Status session={s} full />
          {mood(s) === "blocked" && (
            <IconButton
              title="Dismiss until it asks again"
              onClick={() => void send(path + "/dismiss").catch((e) => setError(message(e)))}
            >
              <X />
            </IconButton>
          )}
        </div>
        <div className="crumb clip" title={s.cwd}>
          <Folder />
          {leaf(s.cwd)}
          {branch && (
            <>
              <GitBranch />
              {branch}
            </>
          )}
        </div>
        <div className="tools push">
          {focusable(s) && (
            <div className="segmented">
              <button
                title="Focus view"
                aria-label="Focus view"
                aria-pressed={!terminal}
                onClick={() => change(false)}
              >
                <FocusIcon />
                <span>Focus</span>
              </button>
              <button
                title="Terminal"
                aria-label="Terminal"
                aria-pressed={terminal}
                onClick={() => change(true)}
              >
                <SquareTerminal />
                <span>Terminal</span>
              </button>
            </div>
          )}
          {grid && (
            <IconButton title="Expand session" onClick={expand}>
              <Maximize2 />
            </IconButton>
          )}
          <IconButton title="Session files" onClick={() => files()}>
            <FileCode2 />
          </IconButton>
          <div
            className="options-menu"
            onBlur={(e) => {
              if (!e.currentTarget.contains(e.relatedTarget)) setMenu(false);
            }}
          >
            <IconButton title="Session actions" aria-expanded={menu} onClick={() => setMenu(!menu)}>
              <Ellipsis />
            </IconButton>
            {menu && (
              <div className="pop" onClick={() => setMenu(false)}>
                <button onClick={() => setSearch("")}>
                  <Search />
                  Find in {terminal ? "terminal" : "chat"}
                </button>
                <button
                  onClick={() => {
                    setName(title(s));
                    setDialog("edit");
                  }}
                >
                  <Pencil />
                  Rename session
                </button>
                <button onClick={download}>
                  <ArrowDownToLine />
                  Download transcript
                </button>
                <button className="danger" onClick={() => setDialog("stop")}>
                  <Trash2 />
                  {running ? "End session" : "Close session"}
                </button>
              </div>
            )}
          </div>
        </div>
      </header>
      {search !== undefined && (
        <div className="pane-search field">
          <Search />
          <input
            autoFocus
            value={search}
            placeholder={terminal ? "Find in terminal" : "Filter conversation"}
            onChange={(e) => setSearch(e.target.value)}
          />
          <IconButton title="Close search" onClick={() => setSearch(undefined)}>
            <X />
          </IconButton>
        </div>
      )}
      {!dialog && <ErrorLine error={error} />}
      {terminal ? (
        <Suspense fallback={<p>Opening terminal…</p>}>
          <Terminal
            s={s}
            bridge={bridge}
            online={online}
            search={search}
            focus={!grid && search === undefined}
          />
        </Suspense>
      ) : (
        <Focus
          s={s}
          memory={memory}
          search={search}
          online={online}
          files={files}
          openTerminal={() => change(true)}
          branch={(value) => setBranch((memory.branch = value))}
        />
      )}
      {!running && (
        <div className="offline">
          Session ended{s.exitCode != null ? " with exit code " + s.exitCode : ""}.
        </div>
      )}
      {dialog === "files" && <Files id={s.id} target={file} close={() => setDialog(undefined)} />}
      {(dialog === "edit" || dialog === "stop") && (
        <Dialog
          title={dialog === "edit" ? "Rename session" : running ? "End session?" : "Close session?"}
          close={() => {
            setError(undefined);
            setDialog(undefined);
          }}
        >
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void submit();
            }}
          >
            {dialog === "edit" ? (
              <label>
                Name
                <input autoFocus value={name} onChange={(e) => setName(e.target.value)} />
              </label>
            ) : (
              <p>
                {running
                  ? "This stops “" + title(s) + "” on the computer. Any work in progress will stop."
                  : "Remove “" + title(s) + "” from the session list?"}
              </p>
            )}
            <ErrorLine error={error} />
            <footer>
              <button type="button" onClick={() => setDialog(undefined)}>
                Cancel
              </button>
              <button
                disabled={dialog === "edit" && !name.trim()}
                className={dialog === "edit" ? "primary" : "danger solid"}
              >
                {dialog === "edit" ? "Save" : running ? "End session" : "Close session"}
              </button>
            </footer>
          </form>
        </Dialog>
      )}
    </section>
  );
}
