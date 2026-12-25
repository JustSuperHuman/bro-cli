import { useEffect, useState } from "react";
import { needsKey, pairingToken, type Session, type Workspace } from "./model";

const key = "terminal-web-access-token";
const initial = new URL(location.href);
let token = pairingToken(location.href) || sessionStorage.getItem(key) || localStorage.getItem(key) || "";
// In the desktop's window this page is another computer's Bro, reached through the account. Bro handles the
// signing in and says which computer it is and which theme the desktop wears; a reload keeps both.
const kept = (name: string) => {
  const given = initial.searchParams.get(name);
  if (given) sessionStorage.setItem("bro.visit." + name, given);
  return given || sessionStorage.getItem("bro.visit." + name) || "";
};
export const visiting = kept("computer");
export const visitTheme = visiting && kept("theme");
// its key too, before the first answer: a reload while the other computer is still being reached keeps the visit
if (visiting && token) sessionStorage.setItem(key, token);
if (initial.search) {
  for (const name of ["token", "access_token", "computer", "theme"]) initial.searchParams.delete(name);
  history.replaceState(null, "", initial);
}
export const host = visiting || location.host;
// Bro's window lists the other computers. A visit shown in the browser has nothing to ask.
const ipc = (window as { ipc?: { postMessage(message: string): void } }).ipc;
export const switchComputer = visiting && ipc ? () => ipc.postMessage("switch") : undefined;
export const sessionPath = (id: string) => "/api/sessions/" + encodeURIComponent(id);
export const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

export class Failure extends Error {
  constructor(
    public status: number,
    text: string,
  ) {
    super(text);
  }
}

async function request(path: string, init: RequestInit = {}) {
  // Cwd, icons and links come from the host. Never forward credentials to an external URL.
  const url = new URL(path, location.origin);
  if (url.origin !== location.origin || !url.pathname.startsWith("/api/"))
    throw Error("Invalid bridge path.");
  const headers = new Headers(init.headers);
  headers.set("x-bro-web", "1");
  if (token && !path.startsWith("/api/web/")) headers.set("x-terminal-web-token", token);
  const res = await fetch(url, { ...init, headers, redirect: "error", cache: "no-store" });
  if (!res.ok) {
    if (res.status === 401 && path !== "/api/bootstrap") window.dispatchEvent(new Event("bro:expired"));
    const data = await res.json().catch(() => null);
    throw new Failure(
      res.status,
      res.status === 401
        ? "Check your access token or sign in with Just Superhuman."
        : data?.message || "Bro couldn’t complete that request (" + res.status + ").",
    );
  }
  return res;
}

export async function get<T>(path: string, signal?: AbortSignal): Promise<T> {
  return (await request(path, { signal })).json();
}
export async function send<T = void>(path: string, body: unknown = {}, method = "POST"): Promise<T> {
  const res = await request(path, {
    method,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  return res.status === 204 ? (undefined as T) : res.json();
}
export async function upload(
  id: string,
  file: File,
  paste = false,
): Promise<{ path: string; pasted: boolean }> {
  const res = await request(sessionPath(id) + "/attachments" + (paste ? "?paste=1" : ""), {
    method: "POST",
    body: file,
  });
  return res.json();
}
export async function blob(path: string, signal?: AbortSignal) {
  return (await request(path, { signal })).blob();
}

export async function connect(input = token) {
  token = input;
  const data = await get<Workspace>("/api/bootstrap", AbortSignal.timeout(15000));
  if (!needsKey(data, !!visiting)) token = "";
  if (token) sessionStorage.setItem(key, token);
  return data;
}
export function forget() {
  token = "";
  localStorage.removeItem(key);
  sessionStorage.removeItem(key);
}

export function useQuery<T>(path?: string, refresh = 0, delay = 0): { data?: T; error?: string } {
  const [result, set] = useState<{ path: string; data?: T; error?: string }>();
  useEffect(() => {
    if (!path) return;
    const ac = new AbortController();
    let timer: number;
    async function read(url: string) {
      try {
        const data = await get<T>(url, ac.signal);
        if (!ac.signal.aborted) set({ path: url, data });
      } catch (e) {
        if (!ac.signal.aborted) set({ path: url, error: message(e) });
      }
      if (refresh && !ac.signal.aborted) timer = window.setTimeout(() => read(url), refresh);
    }
    timer = window.setTimeout(() => read(path), delay);
    return () => {
      ac.abort();
      clearTimeout(timer);
    };
  }, [path, refresh, delay]);
  return result?.path === path ? result || {} : {};
}

type SocketEvent = Partial<Workspace> & {
  type: string;
  session?: Session;
  sessionId?: string;
  screen?: string;
  data?: string;
};
type TerminalOutput = (data: string, reset: boolean, session?: Session) => void;

// A slot per visible terminal. Switching to Focus releases its remote viewer and PTY size.
export class Bridge {
  private socket?: WebSocket;
  private viewers = new Map<string, TerminalOutput>();
  private timer?: number;
  private attempts = 0;
  start(onEvent: (event: SocketEvent) => void, status: (online: boolean) => void) {
    let dead = false;
    const open = () => {
      const url = new URL("/ws", location.href);
      url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
      url.searchParams.set("client", "web");
      if (token) url.searchParams.set("token", token);
      const ws = (this.socket = new WebSocket(url));
      ws.onmessage = ({ data }) => {
        if (dead) return;
        const event: SocketEvent = JSON.parse(data);
        if (event.type === "hello") {
          this.attempts = 0;
          status(true);
          for (const sessionId of this.viewers.keys())
            this.write({ type: "subscribe", sessionId, slot: sessionId });
        }
        // in order with the output, which is drawn for the size it follows
        if (event.type === "session" && event.session) this.viewers.get(event.session.id)?.("", false, event.session);
        if (event.type === "snapshot" || event.type === "output") {
          this.viewers.get(event.sessionId!)?.(
            event.screen ?? event.data ?? "",
            event.type === "snapshot",
            event.session,
          );
        } else if (event.type !== "activity") onEvent(event);
      };
      ws.onclose = () => {
        if (dead) return;
        status(false);
        this.timer = window.setTimeout(
          async () => {
            try {
              await get("/api/bootstrap", AbortSignal.timeout(8000));
            } catch (e) {
              if (e instanceof Failure && e.status === 401) {
                if (!dead) window.dispatchEvent(new Event("bro:expired"));
                return;
              }
            }
            if (!dead) open();
          },
          Math.min(1000 * 2 ** this.attempts++, 15000),
        );
      };
    };
    open();
    return () => {
      dead = true;
      clearTimeout(this.timer);
      this.socket?.close();
    };
  }
  write(data: object) {
    if (this.socket?.readyState !== WebSocket.OPEN) return false;
    this.socket.send(JSON.stringify(data));
    return true;
  }
  watch(id: string, output: TerminalOutput) {
    this.viewers.set(id, output);
    this.write({ type: "subscribe", slot: id, sessionId: id });
    return () => {
      this.viewers.delete(id);
      this.write({ type: "unsubscribe", slot: id });
    };
  }
}
