export type Mood = "blocked" | "working" | "done" | "idle" | "exited";
export const labels = {
  blocked: "Needs you",
  working: "Working",
  done: "Done",
  idle: "Idle",
  exited: "Exited",
};
/** How long a question waits before Claude goes on by itself: when it closes, or where it stopped. */
export interface Timer {
  total: number;
  closesAt?: number;
  pausedAt?: number;
}
export interface Session {
  id: string;
  title: string;
  cwd: string;
  projectId?: string;
  shell: string;
  agent?: string;
  status: string;
  createdAt: string;
  updatedAt: string;
  cols: number;
  rows: number;
  kind?: string;
  agentActivity?: string;
  exitCode?: number;
  recap?: { text: string };
  attention?: {
    state: Mood;
    reason?: string;
    since?: string;
    limit?: { title: string };
    timer?: Timer;
    notice?: { eventId: string; unread: boolean };
  };
  agentFiles?: { sent: number; touched: number; updatedAt: string };
}
export interface Project {
  id: string;
  name: string;
  cwd: string;
  icon?: string;
  iconTone?: string;
  hue?: number;
  automatic?: boolean;
}
export interface Profile {
  id: string;
  label: string;
  group: string;
  shell: string;
  agent?: string;
  description?: string;
}
export interface Orchestrator {
  seq: number;
  state: string;
  error?: string;
  queued: number;
  config: { model: string; reasoning: string };
  transcript: { id: string; role: string; text: string; seq: number; status: string }[];
}
export interface Workspace {
  sessions: Session[];
  projects: Project[];
  profiles: Profile[];
  hosts: { version: string; current: boolean }[];
  orchestrator: Orchestrator;
  server: { urls: { label: string; url: string }[] };
  local?: boolean;
  webAccount?: string;
}
export type Group = Project & { sessions: Session[] };
export interface Step {
  id: string;
  state: string;
  kind: string;
  family?: string;
  label: string;
  detail: string;
  added?: number;
  removed?: number;
  at?: number;
  line?: number;
}
export interface Item {
  kind: "said" | "you" | "note" | "did";
  key: string;
  text: string;
  note?: string;
  steps: Step[];
  at?: number;
  pictures?: string[];
  images?: number;
}
export interface Conversation {
  ready: boolean;
  rev: string;
  total: number;
  items: Item[];
  unchanged?: boolean;
  model?: string;
  effort?: string;
  branch?: string;
  cwd?: string;
  thought?: { text: string; at?: number };
  subagents?: { title: string; state: string }[];
  tasks?: { title: string; state: string; expiresAt?: number }[];
}
export interface Prompt {
  id: string;
  title: string;
  question?: string;
  textInput?: object;
  details?: string[];
  cancel: boolean;
  canSubmit: boolean;
  options: {
    id: string;
    label: string;
    description?: string;
    disabled?: boolean;
    selected?: boolean;
    custom?: boolean;
  }[];
}
export interface Input {
  prompt?: Prompt;
  busy: boolean;
  limit?: { title: string };
}
export interface Controls {
  model?: string;
  defaultModel?: string;
  effort?: string;
  defaultLevel?: string;
  pending: boolean;
  models: { id: string; name: string }[];
  levels: { id: string }[];
}

export function mood(s: Session): Mood {
  if (s.status !== "running") return "exited";
  if (s.attention?.limit) return "blocked";
  return (
    s.attention?.state ??
    (s.agentActivity === "awaiting" ? "blocked" : s.agentActivity === "working" ? "working" : "idle")
  );
}
/** What a question's clock reads at `now`: "23s", "1:05" from a minute up, and how much of it is left (0..1). */
export function countdown(timer: Timer, now: number) {
  const left =
    timer.pausedAt ?? Math.min(timer.total, Math.max(0, Math.ceil(((timer.closesAt ?? now) - now) / 1000)));
  return {
    text: left < 60 ? left + "s" : Math.floor(left / 60) + ":" + String(left % 60).padStart(2, "0"),
    share: left / Math.max(1, timer.total),
    paused: timer.pausedAt !== undefined,
  };
}
export const leaf = (path: string) => path.split(/[\\/]/).filter(Boolean).at(-1) || path;
export const focusable = (s: Session) => s.agent === "claude" || s.agent === "codex";
export const title = (s: Session) => s.title || leaf(s.shell) || "Terminal";
export const detail = (s: Session) =>
  s.attention?.limit?.title || s.attention?.reason || s.recap?.text || s.cwd;
export function byAttention(a: Session, b: Session) {
  const rank = { blocked: 0, working: 1, done: 2, idle: 3, exited: 4 };
  return rank[mood(a)] - rank[mood(b)] || b.updatedAt.localeCompare(a.updatedAt);
}
export function groupProjects(projects: Project[], sessions: Session[]): Group[] {
  const groups = new Map<string, Group>(projects.map((p) => [p.id, { ...p, sessions: [] }]));
  for (const session of [...sessions].sort((a, b) => a.createdAt.localeCompare(b.createdAt))) {
    let p = session.projectId ? groups.get(session.projectId) : projects.find((p) => p.cwd === session.cwd);
    const id = p?.id || session.projectId || "folder:" + session.cwd;
    if (!groups.has(id))
      groups.set(id, { id, name: leaf(session.cwd) || "No project", cwd: session.cwd, sessions: [] });
    groups.get(id)!.sessions.push(session);
  }
  return [...groups.values()];
}
export function matches(s: Session, search: string) {
  return [s.title, s.cwd, s.agent, s.shell, s.recap?.text, s.attention?.reason].some((value) =>
    value?.toLowerCase().includes(search.trim().toLowerCase()),
  );
}
export function upsert(list: Session[], session: Session) {
  return list.some((s) => s.id === session.id)
    ? list.map((s) => (s.id === session.id ? session : s))
    : [...list, session];
}
function clock(secs: number) {
  const part = (n: number) => String(n).padStart(2, "0");
  if (secs < 60) return secs + "s";
  if (secs < 3600) return Math.floor(secs / 60) + "m " + part(secs % 60) + "s";
  return Math.floor(secs / 3600) + "h " + part(Math.floor(secs / 60) % 60) + "m";
}
export function thinking(c?: Conversation, since?: string, now = Date.now()) {
  const last = c?.items.at(-1);
  const recent = last?.at || last?.steps?.at(-1)?.at;
  const thought = c?.thought;
  const heading =
    thought && (!thought.at || !recent || thought.at + 1000 >= recent) ? thought.text : undefined;
  const start = Math.max(recent || 0, Date.parse(since || "") || 0) || now;
  const seconds = Math.max(0, Math.floor((now - start) / 1000));
  const line = heading || (seconds < 12 ? "Thinking" : seconds < 45 ? "Still thinking" : "Deep in thought");
  return seconds < 12 ? line : line + " · " + clock(seconds);
}
export function stepsSummary(steps: Step[], working = true, now = Date.now()) {
  if (!steps.length) return "Activity";
  const live = steps.findLast((s) => s.state === "running");
  if (live) {
    const secs = live.at ? Math.floor((now - live.at) / 1000) : 0;
    return !working ? live.label : live.label + (secs >= 5 ? " · " + clock(secs) : "…");
  }
  if (steps.length === 1) return steps[0].label;
  const counts = new Map<string, number>();
  const skills = steps.filter((s) => s.family === "skill");
  const servers = steps.filter((s) => s.family === "mcp").map((s) => s.detail?.split("\n")[0] || "a server");
  if (skills.length)
    counts.set(skills.length === 1 ? skills[0].label : "Used " + skills.length + " skills", 1);
  for (const s of steps) {
    if (s.family === "skill") continue;
    const name =
      s.family === "mcp"
        ? "mcp"
        : s.kind === "read"
          ? "Read # file"
          : ["edit", "create", "delete"].includes(s.kind)
            ? "Changed # file"
            : s.kind === "run"
              ? "Ran # command"
              : ["search", "web"].includes(s.kind)
                ? "Searched # time"
                : s.kind === "agent"
                  ? "Checked in with subagents # time"
                  : "Used # tool";
    counts.set(name, (counts.get(name) || 0) + 1);
  }
  return [...counts]
    .map(([label, n]) => {
      if (label === "mcp")
        return new Set(servers).size === 1
          ? "Used " + servers[0] + (n > 1 ? " " + n + " times" : "")
          : "Used " + n + " tools";
      if (n === 1 && label === "Searched # time") return "Searched once";
      if (n === 1 && label === "Checked in with subagents # time") return "Checked in with subagents";
      return label.replace("#", n === 1 ? "a" : String(n)) + (n > 1 && label.includes("#") ? "s" : "");
    })
    .join(" · ");
}
export function note(item: Item) {
  switch (item.note) {
    case "interrupted":
      return "Stopped";
    case "compacted":
      return "Earlier conversation summarised";
    case "worked":
      return "Worked " + item.text;
    case "error":
      return item.text || "The turn stopped on an error";
    default:
      return item.text;
  }
}
// Whether to keep sending the key the page was opened with. A computer reached directly or through a web sign-in
// takes requests without one. A visited computer's answer can say either about how it was reached, but the key is
// for the door on this side of it.
/** The text size that shows a whole `cols`x`rows` terminal where `fits` of them have room at `base`. */
export function textSize(
  fits: { cols: number; rows: number },
  size: { cols: number; rows: number },
  base = 13,
  least = 10,
) {
  const scale = Math.min(1, fits.cols / size.cols, fits.rows / size.rows);
  return Math.max(least, Math.floor(base * scale * 4) / 4);
}
export const needsKey = (w: Pick<Workspace, "webAccount" | "local">, visiting: boolean) =>
  visiting || !(w.webAccount || w.local);
export function pairingToken(input: string) {
  try {
    const url = new URL(input);
    return url.searchParams.get("token") || url.searchParams.get("access_token") || "";
  } catch {
    return input.trim();
  }
}
