import {
  lazy,
  Suspense,
  useEffect,
  useRef,
  useState,
  type ReactNode,
  type ButtonHTMLAttributes,
} from "react";
import {
  Bot,
  CircleCheck,
  CircleDot,
  CirclePause,
  LoaderCircle,
  OctagonAlert,
  SquareTerminal,
  Star,
  X,
} from "lucide-react";
import { blob } from "./bridge";
import { countdown, labels, mood, type Project, type Session, type Timer } from "./model";
import bro from "../../../bro-tui/assets/bro.png";

const Syntax = lazy(() => import("./Syntax"));
export function Source({
  text,
  language,
  start,
  line,
}: {
  text: string;
  language: string;
  start?: number;
  line?: number;
}) {
  if (!language || text.length > 80000) return <code>{text}</code>;
  return (
    <Suspense fallback={<code>{text}</code>}>
      <Syntax text={text} language={language} start={start} line={line} />
    </Suspense>
  );
}

export function Logo({ large = false }: { large?: boolean }) {
  return (
    <div className={"brand" + (large ? " large" : "")}>
      <img src={bro} alt="" />
      bro<span>.</span>
    </div>
  );
}
export function Knot() {
  return (
    <svg width="21" height="21" viewBox="0 0 24 24" aria-hidden="true">
      <path
        fill="currentColor"
        d="M4.648 15.873L1.762 15.873L8.822 3.642L14.28 13.093L15.454 13.093L8.822 1.608L0 16.889L4.062 16.889ZM13.732 6.142L15.176 3.642L22.238 15.873L11.324 15.873L10.738 16.889L24 16.889L15.176 1.608L13.146 5.125ZM17.618 18.875L19.061 21.375L4.939 21.375L10.395 11.924L9.807 10.907L3.177 22.392L20.823 22.392L18.791 18.875Z"
      />
    </svg>
  );
}
export function Agent({ agent, kind }: { agent?: string; kind?: string }) {
  if (kind === "orchestrator") return <Star className="gold" fill="currentColor" />;
  if (agent === "claude" || agent === "codex")
    return (
      <span
        role="img"
        aria-label={agent === "claude" ? "Claude Code" : "Codex"}
        className={"agent " + agent}
      />
    );
  return agent && agent !== "shell" ? <Bot className="blue" /> : <SquareTerminal className="blue" />;
}
export function ProjectMark({
  project: p,
}: {
  project: Pick<Project, "icon" | "name" | "hue" | "iconTone">;
}) {
  const [src, set] = useState("");
  useEffect(() => {
    set("");
    if (!p.icon?.startsWith("/api/project-icons/")) return;
    let url = "";
    const ac = new AbortController();
    blob(p.icon, ac.signal)
      .then((data) => {
        if (!ac.signal.aborted) set((url = URL.createObjectURL(data)));
      })
      .catch(() => {});
    return () => {
      ac.abort();
      if (url) URL.revokeObjectURL(url);
    };
  }, [p.icon]);
  const hue = p.hue ?? (p.name.charCodeAt(0) * 17 || 40) % 360;
  return (
    <span
      aria-hidden="true"
      className={"project-mark " + (src ? p.iconTone : "")}
      style={src ? {} : { color: "hsl(" + hue + " 70% 74%)", background: "hsl(" + hue + " 34% 24%)" }}
    >
      {src ? <img src={src} alt="" /> : p.name.slice(0, 1).toUpperCase()}
    </span>
  );
}
export function Status({ session: s, full = false }: { session: Session; full?: boolean }) {
  const state = mood(s);
  const Icon = {
    working: LoaderCircle,
    blocked: OctagonAlert,
    idle: CircleDot,
    done: CircleCheck,
    exited: CirclePause,
  }[state];
  return (
    <span
      className={"status " + state}
      title={s.attention?.reason || labels[state]}
      aria-label={labels[state]}
    >
      <Icon />
      {full && labels[state]}
      {state === "blocked" && s.attention?.timer && <Countdown timer={s.attention.timer} />}
    </span>
  );
}
/** A question's clock, turning with the seconds while it runs. */
export function useClock(timer?: Timer) {
  const [now, setNow] = useState(Date.now);
  const closes = timer?.closesAt;
  useEffect(() => {
    if (!closes) return;
    setNow(Date.now());
    const every = setInterval(() => setNow(Date.now()), 250);
    return () => clearInterval(every);
  }, [closes]);
  return timer && countdown(timer, now);
}
function Countdown({ timer }: { timer: Timer }) {
  const left = useClock(timer)!;
  return <time className={left.paused ? "paused" : ""}>{left.text}</time>;
}
export function IconButton({
  title,
  className = "",
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & { title: string }) {
  return <button type="button" title={title} aria-label={title} className={"icon " + className} {...props} />;
}
export function Dialog({
  title,
  close,
  children,
  wide = false,
}: {
  title: string;
  close: () => void;
  children: ReactNode;
  wide?: boolean;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const node = ref.current!;
    node.showModal();
    return () => node.close();
  }, []);
  return (
    <dialog
      ref={ref}
      className={wide ? "wide" : ""}
      aria-label={title}
      onCancel={(e) => {
        e.preventDefault();
        close();
      }}
      onMouseDown={(e) => {
        if (e.target === ref.current) close();
      }}
    >
      <div className="dialog-body">
        <header>
          <h2>{title}</h2>
          <IconButton title="Close" onClick={close}>
            <X />
          </IconButton>
        </header>
        {children}
      </div>
    </dialog>
  );
}
export function ErrorLine({ error }: { error?: string }) {
  return error ? (
    <p className="error" role="alert">
      {error}
    </p>
  ) : null;
}
