import { useEffect, useRef, useState } from "react";
import { Terminal as XTerm } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon } from "@xterm/addon-search";
import { ArrowDown, ArrowUp, Paperclip } from "lucide-react";
import "@xterm/xterm/css/xterm.css";
import { Bridge, message, upload } from "./bridge";
import { textSize, type Session } from "./model";
import { ErrorLine, IconButton } from "./ui";

const BASE = 13;
const LEAST = 10;

export default function Terminal({
  s,
  bridge,
  search,
  online,
  focus,
}: {
  s: Session;
  bridge: Bridge;
  search?: string;
  online: boolean;
  focus: boolean;
}) {
  const node = useRef<HTMLDivElement>(null);
  const instance = useRef<XTerm>(null);
  const find = useRef<SearchAddon>(null);
  const pick = useRef<HTMLInputElement>(null);
  const [error, setError] = useState<string>();
  const id = s.id;
  const live = online && s.status === "running";
  function input(data: string) {
    if (live && !bridge.write({ type: "input", sessionId: id, data }))
      setError("Connection lost. Try that key again.");
  }
  useEffect(() => {
    if (!node.current || !online) return;
    const term = (instance.current = new XTerm({
      fontFamily: '"JetBrains Mono Variable", Consolas, monospace',
      fontSize: BASE,
      lineHeight: 1.18,
      scrollback: 10000,
      allowTransparency: false,
      cursorBlink: true,
      disableStdin: !live,
      theme: {
        background: "#111317",
        foreground: "#e6e8ee",
        cursor: "#ffcd4b",
        selectionBackground: "#45577d",
        black: "#313540",
        green: "#89d9a8",
        blue: "#77afff",
        yellow: "#ffd169",
      },
    }));
    const fit = new FitAddon();
    term.loadAddon(fit);
    const lookup = (find.current = new SearchAddon());
    term.loadAddon(lookup);
    term.open(node.current);
    term.attachCustomKeyEventHandler((e) => !((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "f"));
    term.onData(input);
    let closed = false,
      ready = false,
      over = false,
      line = -1,
      frame = 0,
      cols = 0,
      rows = 0;
    // Too tall to show whole at a size one can read: the line being written stays in view.
    function follow() {
      const box = node.current;
      const y = term.buffer.active.cursorY;
      if (!over || !box || y === line) return;
      line = y;
      const cell = (term.element?.querySelector(".xterm-screen")?.clientHeight || 0) / term.rows;
      if ((y + 2) * cell > box.scrollTop + box.clientHeight) box.scrollTop = (y + 2) * cell - box.clientHeight;
      else if (y * cell < box.scrollTop) box.scrollTop = y * cell;
    }
    term.onWriteParsed(follow);
    function resize() {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        if (!node.current?.clientWidth || !node.current.clientHeight) return;
        // The session decides its size (another screen may be showing it, or it keeps to a minimum). Ask for what
        // fits here, and show all of what it is.
        term.options.fontSize = BASE;
        const fits = fit.proposeDimensions();
        if (!fits?.cols || !fits.rows) return;
        if (live && ready && (cols !== fits.cols || rows !== fits.rows)) {
          cols = fits.cols;
          rows = fits.rows;
          bridge.write({ type: "resize", sessionId: id, cols, rows });
        }
        // (a cell is a whole number of pixels, so the size worked out may still be a little too large)
        for (let size = textSize(fits, term); ; size -= 0.25) {
          term.options.fontSize = size;
          const now = fit.proposeDimensions();
          over = !!now && (now.cols < term.cols || now.rows < term.rows);
          if (!over || size <= LEAST) break;
        }
        node.current.classList.toggle("over", over);
        follow();
      });
    }
    const stop = bridge.watch(id, (data, reset, session) => {
      // what's written before the size changed is still drawn at the old one
      if (reset || session)
        term.write("", () => {
          if (closed) return;
          if (reset) term.reset();
          ready ||= reset;
          const changed = session && (session.cols !== term.cols || session.rows !== term.rows);
          if (changed) term.resize(session.cols, session.rows);
          if (reset || changed) resize();
        });
      if (data) term.write(data);
    });
    const observer = new ResizeObserver(resize);
    observer.observe(node.current);
    document.fonts.ready.then(() => {
      if (!closed) resize();
    });
    return () => {
      closed = true;
      stop();
      observer.disconnect();
      cancelAnimationFrame(frame);
      term.dispose();
      instance.current = null;
      find.current = null;
    };
  }, [id, live, bridge, online]);
  useEffect(() => {
    if (focus && online) instance.current?.focus();
  }, [focus, online]);
  useEffect(() => {
    if (search) find.current?.findNext(search, { incremental: true });
    else instance.current?.clearSelection();
  }, [search]);
  return (
    <>
      <ErrorLine error={error} />
      <div className="terminal" ref={node} />
      <div className="terminal-keys">
        {search && (
          <>
            <IconButton title="Previous match" onClick={() => find.current?.findPrevious(search)}>
              <ArrowUp />
            </IconButton>
            <IconButton title="Next match" onClick={() => find.current?.findNext(search)}>
              <ArrowDown />
            </IconButton>
          </>
        )}
        {live && (
          <>
            <input
              ref={pick}
              hidden
              type="file"
              accept="image/*,video/*"
              onChange={async (e) => {
                const file = e.target.files?.[0];
                e.target.value = "";
                if (!file) return;
                try {
                  const result = await upload(id, file, true);
                  if (!result.pasted) throw Error("The terminal didn’t accept the attachment.");
                  setError(undefined);
                } catch (e) {
                  setError(message(e));
                }
              }}
            />
            <IconButton title="Paste an attachment path" onClick={() => pick.current?.click()}>
              <Paperclip />
            </IconButton>
            {Object.entries({
              Esc: "\x1b",
              Tab: "\t",
              "Ctrl C": "\x03",
              "Ctrl D": "\x04",
              "←": "\x1b[D",
              "↑": "\x1b[A",
              "↓": "\x1b[B",
              "→": "\x1b[C",
              Enter: "\r",
            }).map(([key, value]) => (
              <button key={key} onMouseDown={(e) => e.preventDefault()} onClick={() => input(value)}>
                {key}
              </button>
            ))}
          </>
        )}
        <IconButton
          title="Jump to latest"
          className="push"
          onClick={() => instance.current?.scrollToBottom()}
        >
          <ArrowDown />
        </IconButton>
      </div>
    </>
  );
}
