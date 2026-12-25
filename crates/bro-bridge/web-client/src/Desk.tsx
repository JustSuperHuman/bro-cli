import { useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  ChevronDown,
  ChevronRight,
  CircleAlert,
  Ellipsis,
  FolderPlus,
  LayoutGrid,
  ListFilter,
  ListTree,
  LogOut,
  Menu,
  Monitor,
  Moon,
  PanelLeft,
  Plus,
  Search,
  Settings2,
  Star,
  Sun,
  X,
} from "lucide-react";
import { Bridge, host, message, send, switchComputer, useQuery, visiting, visitTheme } from "./bridge";
import {
  byAttention,
  detail,
  groupProjects,
  labels,
  matches,
  mood,
  title,
  upsert,
  type Group,
  type Mood,
  type Project,
  type Session,
  type Workspace,
} from "./model";
import { Agent, Dialog, ErrorLine, IconButton, Knot, Logo, ProjectMark, Status } from "./ui";
import { Launcher } from "./Launcher";
import { Pane, type Memory } from "./Pane";
import { Orchestrator } from "./Orchestrator";

type View = "session" | "grid" | "all" | "blocked" | "orchestrator";
type Overlay =
  { kind: "launch" | "project" | "settings"; project?: Project } | { kind: "edit"; project: Project };

export function Desk({ initial, disconnect }: { initial: Workspace; disconnect: () => Promise<void> }) {
  const [data, setData] = useState(initial);
  const [bridge] = useState(() => new Bridge());
  const [memory] = useState(() => new Map<string, Memory>());
  const [online, setOnline] = useState(false);
  const [view, setView] = useState<View>("session");
  const [selected, setSelected] = useState(() => sessionStorage.getItem("bro.selection"));
  const [overlay, setOverlay] = useState<Overlay>();
  const [mobile, setMobile] = useState(false);
  const [hidden, setHidden] = useState(() => localStorage.getItem("bro.sidebar") === "hidden");
  const [theme, setTheme] = useState(() => visitTheme || localStorage.getItem("bro.theme") || "graphite");
  const [filter, setFilter] = useState("");
  const [folded, setFolded] = useState<Set<string>>(() => new Set());
  const [recents, setRecents] = useState(false);
  const [error, setError] = useState<string>();
  const search = useRef<HTMLInputElement>(null);
  const width = useRef<HTMLDivElement>(null);
  useEffect(
    () =>
      bridge.start((event) => {
        if (event.type === "hello") setData((d) => ({ ...d, ...event }));
        else if (event.type === "sessions" && event.sessions)
          setData((d) => ({ ...d, sessions: event.sessions! }));
        else if (event.type === "session" && event.session)
          setData((d) => ({ ...d, sessions: upsert(d.sessions, event.session!) }));
        else if (event.type === "projects" && event.projects)
          setData((d) => ({ ...d, projects: event.projects! }));
        else if (event.type === "profiles" && event.profiles)
          setData((d) => ({ ...d, profiles: event.profiles! }));
        else if (event.type === "exit")
          setData((d) => ({
            ...d,
            sessions: d.sessions.map((s) => (s.id === event.sessionId ? { ...s, status: "exited" } : s)),
          }));
      }, setOnline),
    [bridge],
  );
  const groups = useMemo(() => groupProjects(data.projects, data.sessions), [data.projects, data.sessions]);
  const active = data.sessions.find((s) => s.id === selected) || [...data.sessions].sort(byAttention)[0];
  const current = groups.find((g) => g.sessions.includes(active));
  const blocked = data.sessions.filter((s) => mood(s) === "blocked");
  const recent = groups.filter((g) => !g.sessions.length);
  const single = view === "session" || view === "grid";
  const grid = view === "grid" && !!current && current.sessions.length > 1;
  const label = single
    ? current?.name || "New session"
    : view === "all"
      ? "All sessions"
      : view === "blocked"
        ? "Needs you"
        : "Orchestrator";
  useEffect(() => {
    document.title = (single && active ? title(active) : label) + " · Bro";
    if (active && single) {
      setSelected(active.id);
      sessionStorage.setItem("bro.selection", active.id);
      document.querySelector(".tabs .active")?.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
  }, [active?.id, active?.title, single, grid, label]);
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    localStorage.setItem("bro.theme", theme);
  }, [theme]);
  useEffect(() => {
    localStorage.setItem("bro.sidebar", hidden ? "hidden" : "open");
  }, [hidden]);
  function open(s: Session) {
    setSelected(s.id);
    go("session");
  }
  function go(next: View) {
    setMobile(false);
    setOverlay(undefined);
    setView(next);
    setError(undefined);
  }
  function launch(project?: Project) {
    setMobile(false);
    setOverlay({ kind: "launch", project });
  }
  function started(s: Session) {
    setData((d) => ({ ...d, sessions: upsert(d.sessions, s) }));
    setFilter("");
    open(s);
  }
  function toggleSidebar() {
    if (matchMedia("(max-width: 800px)").matches) setMobile((v) => !v);
    else setHidden((v) => !v);
  }
  useEffect(() => {
    function keys(e: KeyboardEvent) {
      if (overlay || document.querySelector("dialog[open]")) return;
      if (e.key === "Escape" && mobile) setMobile(false);
      if (!e.altKey || e.ctrlKey || e.metaKey) return;
      const k = e.key.toLowerCase();
      if (k === "0") go("all");
      else if (k === "n") launch(current);
      else if (k === "t" && current) setView(grid ? "session" : "grid");
      else if (k === "b") {
        setHidden(false);
        if (matchMedia("(max-width: 800px)").matches) setMobile(true);
        requestAnimationFrame(() => search.current?.focus());
      } else if (/^[1-9]$/.test(k) && current?.sessions[+k - 1]) open(current.sessions[+k - 1]);
      else return;
      e.preventDefault();
    }
    window.addEventListener("keydown", keys);
    return () => window.removeEventListener("keydown", keys);
  });
  const q = filter.trim().toLowerCase();
  function group(g: Group) {
    const rows =
      !q || g.name.toLowerCase().includes(q) ? g.sessions : g.sessions.filter((s) => matches(s, q));
    if (!rows.length && (g.sessions.length || (q && !g.name.toLowerCase().includes(q)))) return null;
    const expanded = q || !folded.has(g.id);
    return (
      <section className="project" key={g.id}>
        <div className="row group">
          <button
            className="grow"
            title={g.cwd}
            onClick={() => {
              if (!g.sessions.length) return launch(g);
              const next = new Set(folded);
              next.delete(g.id);
              setFolded(next);
              open(current === g ? active : rows[0]);
            }}
          >
            <ProjectMark project={g} />
            <b className="clip">{g.name}</b>
            {g.sessions.length > 0 && <small>{g.sessions.length}</small>}
          </button>
          {!!g.sessions.length && !q && (
            <IconButton
              className="fold"
              title={(expanded ? "Collapse " : "Expand ") + g.name}
              aria-expanded={!!expanded}
              onClick={() => {
                const next = new Set(folded);
                if (expanded) next.add(g.id);
                else next.delete(g.id);
                setFolded(next);
              }}
            >
              {expanded ? <ChevronDown /> : <ChevronRight />}
            </IconButton>
          )}
          {data.projects.some((p) => p.id === g.id) && (
            <IconButton title={"Manage " + g.name} onClick={() => setOverlay({ kind: "edit", project: g })}>
              <Ellipsis />
            </IconButton>
          )}
          <IconButton title={"New session in " + g.name} onClick={() => launch(g)}>
            <Plus />
          </IconButton>
        </div>
        {expanded &&
          rows.map((s) => (
            <button
              key={s.id}
              className={"session-link " + (single && s === active ? "selected" : "")}
              aria-current={single && s === active}
              title={detail(s)}
              onClick={() => open(s)}
            >
              <Agent {...s} />
              <span className="stack">
                <b>{title(s)}</b>
                {(s.attention?.reason || s.recap?.text) && <small className={mood(s)}>{detail(s)}</small>}
              </span>
              <Status session={s} />
            </button>
          ))}
      </section>
    );
  }
  const shown = groups
    .filter((g) => g.sessions.length || q)
    .map(group)
    .filter(Boolean);
  const close = () => setOverlay(undefined);
  return (
    <div
      ref={width}
      className={"desk " + (hidden ? "collapsed " : "") + (mobile ? "drawer" : "")}
      style={{ "--side": (Number(localStorage.getItem("bro.width")) || 282) + "px" } as React.CSSProperties}
    >
      {mobile && <button className="shade" aria-label="Dismiss menu" onClick={() => setMobile(false)} />}
      <aside>
        <header>
          <Logo />
          <IconButton title="Hide sidebar" className="push" onClick={toggleSidebar}>
            <PanelLeft />
          </IconButton>
        </header>
        {visiting &&
          (switchComputer ? (
            <button className="system" title="Switch computer" onClick={switchComputer}>
              <Monitor />
              <span className="clip">{visiting}</span>
              <ChevronDown />
            </button>
          ) : (
            <div className="system">
              <Monitor />
              <span className="clip">{visiting}</span>
            </div>
          ))}
        <button className="primary new" onClick={() => launch(current)}>
          <Plus />
          New session<kbd>Alt N</kbd>
        </button>
        <nav aria-label="Workspace">
          <button className={view === "all" ? "active" : ""} onClick={() => go("all")}>
            <ListTree />
            All sessions<small>{data.sessions.length}</small>
          </button>
          <button className={view === "blocked" ? "active" : ""} onClick={() => go("blocked")}>
            <CircleAlert className={blocked.length ? "blocked" : ""} />
            Needs you<small className={blocked.length ? "alert-count" : ""}>{blocked.length}</small>
          </button>
          <button className={view === "orchestrator" ? "active" : ""} onClick={() => go("orchestrator")}>
            <Star className="gold" />
            Orchestrator
          </button>
        </nav>
        <div className="side-heading">
          Projects
          <IconButton title="Add project" onClick={() => setOverlay({ kind: "project" })}>
            <FolderPlus />
          </IconButton>
        </div>
        <div className="field side-search">
          <Search />
          <input
            ref={search}
            type="text"
            placeholder="Filter projects and sessions"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") setFilter("");
            }}
          />
          {filter ? (
            <IconButton title="Clear filter" onClick={() => setFilter("")}>
              <X />
            </IconButton>
          ) : (
            <kbd>Alt B</kbd>
          )}
        </div>
        <div className="scroll project-list">
          {shown}
          {!shown.length && (q || !recent.length) && (
            <p className="side-empty">
              {q ? "No matching sessions or projects." : "Projects appear here when you start a session."}
            </p>
          )}
          {!q && recent.length > 0 && (
            <>
              <button className="recent" aria-expanded={recents} onClick={() => setRecents(!recents)}>
                {recents ? <ChevronDown /> : <ChevronRight />}Recent <small>{recent.length}</small>
              </button>
              {recents && recent.map(group)}
            </>
          )}
        </div>
        <Usage />
        <button className="identity" onClick={() => setOverlay({ kind: "settings" })}>
          <span className="avatar">{initial.webAccount ? <Knot /> : <Monitor />}</span>
          <span className="stack">
            <b>{initial.webAccount || host}</b>
            <small>
              <i className={online ? "online" : ""} />
              {online ? (initial.webAccount ? host : "Connected") : "Reconnecting…"}
            </small>
          </span>
          <Settings2 />
        </button>
        <div
          className="resize"
          onPointerDown={(e) => {
            e.currentTarget.setPointerCapture(e.pointerId);
          }}
          onPointerMove={(e) => {
            if (!e.currentTarget.hasPointerCapture(e.pointerId)) return;
            const w = Math.max(252, Math.min(450, e.clientX));
            width.current?.style.setProperty("--side", w + "px");
            localStorage.setItem("bro.width", String(w));
          }}
        />
      </aside>
      <main className="workspace">
        <header className="top">
          <IconButton className="menu" title="Show sidebar" onClick={toggleSidebar}>
            <Menu />
          </IconButton>
          {single && current ? (
            <>
              <button
                className="project-title"
                title={"Show " + current.name + " sessions"}
                onClick={() => setView(current.sessions.length > 1 ? "grid" : "session")}
              >
                <ProjectMark project={current} />
                <b className="clip">{current.name}</b>
              </button>
              <div className="tabs">
                {current.sessions.length > 1 && (
                  <button className={grid ? "active" : ""} onClick={() => setView(grid ? "session" : "grid")}>
                    All
                  </button>
                )}
                {current.sessions.map((s) => (
                  <button
                    className={!grid && s === active ? "active" : ""}
                    key={s.id}
                    title={title(s)}
                    onClick={() => open(s)}
                  >
                    <Agent {...s} />
                    <span className="clip">{title(s)}</span>
                    <Status session={s} />
                  </button>
                ))}
              </div>
              {current.sessions.length > 1 && (
                <IconButton
                  className={grid ? "active" : ""}
                  title={grid ? "Show one session" : "Tile project sessions (Alt T)"}
                  onClick={() => setView(grid ? "session" : "grid")}
                >
                  <LayoutGrid />
                </IconButton>
              )}
            </>
          ) : (
            <>
              {!single && active && (
                <IconButton title="Back to session" onClick={() => go("session")}>
                  <ArrowLeft />
                </IconButton>
              )}
              <h2 className="grow">{label}</h2>
            </>
          )}
          <IconButton title="New session" onClick={() => launch(current)}>
            <Plus />
          </IconButton>
        </header>
        {!online && (
          <div className="offline" role="status">
            Connecting to {host}…
          </div>
        )}
        <ErrorLine error={error} />
        {single && active ? (
          <div className={grid ? "panes grid" : "panes"}>
            {(grid ? current!.sessions : [active]).map((s) => {
              if (!memory.has(s.id)) memory.set(s.id, { text: "", attachments: [], sent: [], history: [] });
              return (
                <Pane
                  key={s.id}
                  s={s}
                  bridge={bridge}
                  memory={memory.get(s.id)!}
                  grid={grid}
                  online={online}
                  expand={() => open(s)}
                  focus={() => setSelected(s.id)}
                  active={s === active}
                />
              );
            })}
          </div>
        ) : single ? (
          <div className="empty-launch scroll">
            <div>
              <h1>Start a session</h1>
              <Launcher profiles={data.profiles} onStart={started} />
            </div>
          </div>
        ) : view === "orchestrator" ? (
          <Orchestrator initial={initial.orchestrator} settings={!initial.webAccount} />
        ) : (
          <SessionList
            key={view}
            groups={groups}
            needs={view === "blocked"}
            open={open}
            create={() => launch(current)}
          />
        )}
      </main>
      {(overlay?.kind === "launch" || overlay?.kind === "project") && (
        <Dialog title={overlay.kind === "launch" ? "New session" : "Add project"} close={close}>
          <Launcher
            profiles={data.profiles}
            project={overlay.project}
            onStart={started}
            close={close}
            addProject={overlay.kind === "project" ? (p) => launch(p) : undefined}
          />
        </Dialog>
      )}
      {overlay?.kind === "edit" && <EditProject project={overlay.project} close={close} />}
      {overlay?.kind === "settings" && (
        <Dialog title="Workspace settings" close={close}>
          <div className="settings">
            <h3>{initial.webAccount || host}</h3>
            <p>
              {visiting
                ? "Open through your Just Superhuman account"
                : initial.webAccount
                  ? "Signed in with Just Superhuman"
                  : initial.local
                    ? "On this computer"
                    : "Paired with an access token"}{" "}
              · Bro {data.hosts?.find((h) => h.current)?.version}
            </p>
            <div className="row">
              <b>Appearance</b>
              <div className="segmented push">
                <button aria-pressed={theme === "graphite"} onClick={() => setTheme("graphite")}>
                  <Moon />
                  Graphite
                </button>
                <button aria-pressed={theme === "paper"} onClick={() => setTheme("paper")}>
                  <Sun />
                  Paper
                </button>
              </div>
            </div>
            {!visiting && !initial.webAccount && initial.server.urls.length > 0 && (
              <details>
                <summary>Connection links</summary>
                <p>
                  Anyone with a pairing link can control these sessions. Share it only with people you trust.
                </p>
                {initial.server.urls.map((u) => (
                  <label key={u.url}>
                    {u.label}
                    <input readOnly value={u.url} onFocus={(e) => e.target.select()} />
                  </label>
                ))}
              </details>
            )}
            <details>
              <summary>Keyboard shortcuts</summary>
              <p>
                Alt N starts a session. Alt B filters projects. Alt 0 opens all sessions. Alt 1–9 selects a
                tab. Alt T tiles the project.
              </p>
            </details>
            {!visiting && (
              <button
                className="secondary"
                onClick={() =>
                  disconnect().catch((e) => {
                    close();
                    setError(message(e));
                  })
                }
              >
                <LogOut />
                {initial.webAccount
                  ? "Sign out"
                  : initial.local
                    ? "Open sign-in screen"
                    : "Disconnect and forget token"}
              </button>
            )}
          </div>
        </Dialog>
      )}
    </div>
  );
}

function EditProject({ project, close }: { project: Project; close: () => void }) {
  const [name, setName] = useState(project.name);
  const [error, setError] = useState<string>();
  const [remove, setRemove] = useState(false);
  async function save() {
    try {
      await send("/api/projects/" + encodeURIComponent(project.id), { name }, remove ? "DELETE" : "PATCH");
      close();
    } catch (e) {
      setError(message(e));
    }
  }
  return (
    <Dialog title={remove ? "Remove project?" : "Manage project"} close={close}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void save();
        }}
      >
        <p>{project.cwd}</p>
        {remove ? (
          <p>The folder and its sessions stay on this computer.</p>
        ) : (
          <label>
            Project name
            <input autoFocus value={name} onChange={(e) => setName(e.target.value)} />
          </label>
        )}
        <ErrorLine error={error} />
        <footer>
          {!project.automatic && !remove && (
            <button type="button" className="danger" onClick={() => setRemove(true)}>
              Remove project
            </button>
          )}
          <button type="button" onClick={close}>
            Cancel
          </button>
          <button className="primary" disabled={!remove && !name.trim()}>
            {remove ? "Remove" : "Save"}
          </button>
        </footer>
      </form>
    </Dialog>
  );
}

function SessionList({
  groups,
  needs,
  open,
  create,
}: {
  groups: Group[];
  needs: boolean;
  open: (s: Session) => void;
  create: () => void;
}) {
  const [query, setQuery] = useState("");
  const [state, setState] = useState<Mood | "all">(needs ? "blocked" : "all");
  const rows = groups
    .flatMap((g) => g.sessions.map((s) => ({ s, g })))
    .filter(
      ({ s, g }) =>
        (state === "all" || mood(s) === state) &&
        (matches(s, query) || g.name.toLowerCase().includes(query.toLowerCase())),
    )
    .sort((a, b) => byAttention(a.s, b.s));
  return (
    <div className="session-page scroll">
      <div>
        <div className="field">
          <ListFilter />
          <input
            placeholder="Find a project, session or folder"
            autoFocus
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && rows.length) open(rows[0].s);
            }}
          />
        </div>
        {!needs && (
          <div className="filters">
            {(["all", "blocked", "working", "done", "idle", "exited"] as const).map((f) => (
              <button key={f} aria-pressed={state === f} onClick={() => setState(f)}>
                {f === "all" ? "All" : labels[f]}
              </button>
            ))}
          </div>
        )}
        {!rows.length && (
          <div className="blank">
            <h3>{needs && !query ? "Nothing needs your attention" : "No matching sessions"}</h3>
            <button className="secondary" onClick={create}>
              <Plus />
              New session
            </button>
          </div>
        )}
        {rows.map(({ s, g }) => (
          <button className="list-row" key={s.id} onClick={() => open(s)}>
            <ProjectMark project={g} />
            <span className="stack">
              <b>
                <Agent {...s} />
                {title(s)}
              </b>
              <small>{g.name}</small>
            </span>
            <span className="clip">{detail(s)}</span>
            <Status session={s} full />
            <ChevronRight />
          </button>
        ))}
      </div>
    </div>
  );
}

type Meter = {
  id: string;
  app: string;
  name: string;
  fiveHour?: { usedPct: number };
  weekly?: { usedPct: number };
  stale: boolean;
};
function Usage() {
  const { data } = useQuery<{ logins?: Meter[] }>("/api/usage", 60000);
  const logins = data?.logins?.filter((m) => m.fiveHour || m.weekly);
  if (!logins?.length) return null;
  const left = (v?: { usedPct: number }) => (v ? Math.max(0, Math.round(100 - v.usedPct)) + "%" : "–");
  return (
    <details className="usage" open>
      <summary>
        Usage left <span>5h</span>
        <span>Week</span>
      </summary>
      <div className="scroll">
        {logins.map((m) => (
          <div className="row" title={m.stale ? "Last known usage" : m.name} key={m.id}>
            <Agent agent={m.app} />
            <span className="clip">{m.name || m.app}</span>
            <small>{left(m.fiveHour)}</small>
            <small>{left(m.weekly)}</small>
          </div>
        ))}
      </div>
    </details>
  );
}
