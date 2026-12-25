import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { ArrowLeft, ArrowUpRight, KeyRound, LoaderCircle, Monitor } from "lucide-react";
import { Failure, connect, forget, host, message, send, switchComputer, visiting, visitTheme } from "./bridge";
import { pairingToken, type Workspace } from "./model";
import { ErrorLine, Knot, Logo } from "./ui";
import { Desk } from "./Desk";
import "./style.css";
import "./workspace.css";
import "./panes.css";

type Approval = { code: string; url: string; interval: number; expiresIn: number };
function Login({
  enter,
  initialError,
  local,
}: {
  enter: (w: Workspace) => void;
  initialError?: string;
  local: boolean;
}) {
  const [manual, setManual] = useState(false);
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(initialError);
  const [approval, setApproval] = useState<Approval>();
  const [retry, setRetry] = useState(!!initialError);

  useEffect(() => {
    document.title = "Bro";
  }, []);
  useEffect(() => {
    if (!approval) return;
    const deadline = Date.now() + approval.expiresIn * 1000;
    let cancelled = false;
    let timer: number;
    async function poll() {
      try {
        if (Date.now() > deadline) throw new Failure(410, "The code expired. Start again.");
        const result = await send<{ pending: boolean; interval: number }>("/api/web/poll");
        if (cancelled) return;
        if (result.pending) {
          setError(undefined);
          timer = window.setTimeout(poll, result.interval * 1000);
        } else {
          forget();
          const w = await connect("");
          if (!cancelled) enter(w);
        }
      } catch (e) {
        if (cancelled) return;
        setError(message(e));
        if (e instanceof Failure && e.status < 500) setApproval(undefined);
        else timer = window.setTimeout(poll, 8000);
      }
    }
    timer = window.setTimeout(poll, approval.interval * 1000);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [approval, enter]);

  async function signIn() {
    setBusy(true);
    setError(undefined);
    // Open synchronously so a user gesture owns the tab. The link also works with popups blocked.
    const tab = window.open("about:blank", "_blank");
    if (tab) tab.opener = null;
    try {
      const challenge = await send<Approval>("/api/web/login");
      setApproval(challenge);
      if (tab) tab.location.replace(challenge.url);
    } catch (e) {
      tab?.close();
      setError(message(e));
    } finally {
      setBusy(false);
    }
  }
  async function open(token?: string) {
    setBusy(true);
    setError(undefined);
    try {
      enter(await connect(token));
    } catch (e) {
      setError(message(e));
      setBusy(false);
      setRetry(!(e instanceof Failure && e.status === 401));
    }
  }
  function back() {
    if (approval) void send("/api/web/logout").catch(() => {});
    setApproval(undefined);
    setManual(false);
    setError(undefined);
  }
  return (
    <main className="gateway">
      <div className="signin">
        <Logo large />
        <h1>{approval ? "Approve this browser" : manual ? "Use an access token" : "Connect to Bro"}</h1>
        <div className="address">
          <Monitor />
          {host}
        </div>
        {approval ? (
          <>
            <p>Check that the code matches on Just Superhuman, then approve access to this computer.</p>
            <div className="code">{approval.code}</div>
            <a className="primary btn" href={approval.url} target="_blank" rel="noreferrer">
              Open Just Superhuman <ArrowUpRight />
            </a>
            <span className="waiting" role="status">
              <LoaderCircle className="spin" />
              Waiting for approval
            </span>
          </>
        ) : manual ? (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void open(pairingToken(text));
            }}
          >
            <label>
              Pairing link or access token
              <input
                type="password"
                autoComplete="off"
                placeholder="Paste from Bro’s session server"
                autoFocus
                value={text}
                onChange={(e) => setText(e.target.value)}
              />
            </label>
            <button className="primary" disabled={busy || !pairingToken(text)}>
              {busy ? "Connecting…" : "Connect"}
            </button>
          </form>
        ) : (
          <>
            <p>Sign in with the account that has access to this computer’s sessions.</p>
            <button className="primary" onClick={signIn} disabled={busy}>
              <Knot />
              {busy ? "Connecting…" : "Continue with Just Superhuman"}
            </button>
            <button
              className="secondary"
              onClick={() => {
                setManual(true);
                setError(undefined);
              }}
              disabled={busy}
            >
              <KeyRound />
              Use an access token
            </button>
            {(local || retry) && (
              <button disabled={busy} onClick={() => open()}>
                {local ? "Continue on this computer" : "Retry connection"}
              </button>
            )}
          </>
        )}
        <ErrorLine error={error} />
        {(manual || approval) && (
          <button onClick={back} disabled={busy}>
            <ArrowLeft />
            Back
          </button>
        )}
      </div>
    </main>
  );
}

// Another computer's Bro that stopped answering: the way back in is to ask again, not to sign in here.
function Away({ enter, reason }: { enter: (w: Workspace) => void; reason?: string }) {
  const [error, setError] = useState(reason);
  const [busy, setBusy] = useState(false);
  async function retry() {
    setBusy(true);
    try {
      enter(await connect());
    } catch (e) {
      setError(message(e));
      setBusy(false);
    }
  }
  return (
    <main className="gateway">
      <div className="signin">
        <Logo large />
        <h1>{visiting} isn’t answering</h1>
        <ErrorLine error={error} />
        <button className="primary" onClick={retry} disabled={busy}>
          {busy ? "Connecting…" : "Try again"}
        </button>
        {switchComputer && <button onClick={switchComputer}>Switch computer</button>}
      </div>
    </main>
  );
}

function App() {
  const [data, setData] = useState<Workspace>();
  const [ready, setReady] = useState(false);
  const [reason, setReason] = useState<string>();
  const [local, setLocal] = useState(false);
  useEffect(() => {
    if (visitTheme) document.documentElement.dataset.theme = visitTheme;
    connect()
      .then(setData)
      .catch((e) => {
        if (e instanceof Failure && e.status === 401 && !visiting) forget();
        else setReason(message(e));
      })
      .finally(() => setReady(true));
    const expired = () => {
      forget();
      setReason("Your connection ended. Sign in again.");
      setData(undefined);
    };
    window.addEventListener("bro:expired", expired);
    return () => window.removeEventListener("bro:expired", expired);
  }, []);
  async function disconnect() {
    if (data?.webAccount) await send("/api/web/logout");
    forget();
    setReason(undefined);
    setLocal(!!data?.local);
    setData(undefined);
  }
  if (!ready)
    return (
      <main className="gateway">
        <Logo large />
      </main>
    );
  if (!data && visiting) return <Away enter={setData} reason={reason} />;
  if (!data) return <Login enter={setData} local={local} initialError={reason} />;
  return <Desk initial={data} disconnect={disconnect} />;
}

createRoot(document.getElementById("root")!).render(<App />);
