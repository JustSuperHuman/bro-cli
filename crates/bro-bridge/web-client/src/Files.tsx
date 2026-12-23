import { useEffect, useState } from "react";
import { ArrowDownToLine, ArrowLeft, File, Search } from "lucide-react";
import { blob, message, sessionPath, useQuery } from "./bridge";
import { leaf } from "./model";
import { Dialog, ErrorLine, IconButton, Source } from "./ui";

export type Target = { path: string; line?: number };
type Hit = Target & { relativePath?: string; kind?: string };
type Preview = {
  path: string;
  kind: string;
  url?: string;
  content?: string;
  data?: string;
  mimeType: string;
  line: number;
  startLine: number;
  endLine: number;
  totalLines: number;
  language: string;
};

function Media({ file }: { file: Preview }) {
  const [src, setSrc] = useState(file.data ? "data:" + file.mimeType + ";base64," + file.data : "");
  const [error, setError] = useState<string>();
  useEffect(() => {
    if (!file.url || file.data) return;
    const ac = new AbortController();
    let url = "";
    blob(file.url, ac.signal)
      .then((b) => {
        if (!ac.signal.aborted) setSrc((url = URL.createObjectURL(b)));
      })
      .catch((e) => {
        if (!ac.signal.aborted) setError(message(e));
      });
    return () => {
      ac.abort();
      if (url) URL.revokeObjectURL(url);
    };
  }, [file]);
  if (error) return <ErrorLine error={error} />;
  if (!src) return <p>Opening media…</p>;
  return (
    <div className="media">
      {file.kind === "image" ? (
        <img src={src} alt={leaf(file.path)} />
      ) : file.kind === "video" ? (
        <video controls src={src} />
      ) : (
        <audio controls src={src} />
      )}
      <a className="btn secondary" href={src} download={leaf(file.path)}>
        <ArrowDownToLine />
        Download
      </a>
    </div>
  );
}

export function Files({ id, target, close }: { id: string; target?: Target; close: () => void }) {
  const [chosen, setChosen] = useState(target);
  const [q, setQ] = useState("");
  const base = sessionPath(id);
  const agent = useQuery<{ sent: Hit[]; touched: Hit[] }>(chosen || q ? undefined : base + "/agent-files");
  const hits = useQuery<{ files: Hit[] }>(
    !chosen ? base + "/files?limit=70&q=" + encodeURIComponent(q) : undefined,
    0,
    150,
  );
  const result = useQuery<Preview>(
    chosen
      ? base + "/file?path=" + encodeURIComponent(chosen.path) + "&line=" + (chosen.line || 1)
      : undefined,
  );
  const preview = result.data;
  const section = (name: string, list?: Hit[]) =>
    list?.length ? (
      <section>
        <h3>{name}</h3>
        {list
          .filter((f) => f.kind !== "directory")
          .map((f, i) => (
            <button key={i} title={f.path} onClick={() => setChosen(f)}>
              <File />
              <span className="clip">{f.relativePath || f.path}</span>
              <small className="push">{f.kind}</small>
            </button>
          ))}
      </section>
    ) : null;
  return (
    <Dialog title={chosen ? leaf(chosen.path) : "Session files"} close={close} wide>
      {chosen ? (
        <div className="preview">
          <div className="row">
            <IconButton title="Session files" onClick={() => setChosen(undefined)}>
              <ArrowLeft />
            </IconButton>
            <small className="clip" title={chosen.path}>
              {chosen.path}
            </small>
          </div>
          <ErrorLine error={result.error} />
          {!preview && !result.error && <p>Opening file…</p>}
          {preview &&
            (preview.kind === "text" ? (
              <>
                <pre
                  className="scroll"
                  ref={(el) => {
                    if (el && chosen.line)
                      el.scrollTop = Math.max(
                        0,
                        (chosen.line - preview.startLine) * parseFloat(getComputedStyle(el).lineHeight) -
                          el.clientHeight / 2,
                      );
                  }}
                >
                  <Source
                    text={preview.content || ""}
                    language={preview.language || "text"}
                    start={preview.startLine}
                    line={chosen.line}
                  />
                </pre>
                <div className="row">
                  <button
                    disabled={preview.startLine <= 1}
                    onClick={() => setChosen({ ...chosen, line: Math.max(1, preview.startLine - 150) })}
                  >
                    Earlier
                  </button>
                  <small>
                    Lines {preview.startLine}–{preview.endLine} of {preview.totalLines}
                  </small>
                  <button
                    disabled={preview.endLine >= preview.totalLines}
                    onClick={() => setChosen({ ...chosen, line: preview.endLine + 150 })}
                  >
                    Later
                  </button>
                </div>
              </>
            ) : (
              <Media file={preview} />
            ))}
        </div>
      ) : (
        <>
          <div className="field">
            <Search />
            <input
              autoFocus
              placeholder="Find a file in this folder"
              value={q}
              onChange={(e) => setQ(e.target.value)}
            />
          </div>
          <div className="file-list scroll">
            <ErrorLine error={hits.error || agent.error} />
            {section("Sent to you", agent.data?.sent)}
            {section("Recently used", agent.data?.touched)}
            {section(q ? "Matches" : "Project files", hits.data?.files)}
            {!hits.data && !hits.error && <p>Looking for files…</p>}
            {hits.data &&
              !hits.data.files.length &&
              !agent.data?.sent?.length &&
              !agent.data?.touched?.length && <p>No files found.</p>}
          </div>
        </>
      )}
    </Dialog>
  );
}
