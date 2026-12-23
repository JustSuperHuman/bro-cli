import { useState } from "react";
import {
  ArrowUp,
  Check,
  ChevronRight,
  CornerDownLeft,
  Folder,
  FolderOpen,
  House,
  Search,
  X,
} from "lucide-react";
import { message, send, useQuery } from "./bridge";
import { Agent, ErrorLine, IconButton, ProjectMark } from "./ui";
import { leaf, type Profile, type Project, type Session } from "./model";

type FolderHit = Pick<Project, "icon" | "name" | "hue" | "iconTone"> & { path: string };
type Results = {
  folders: FolderHit[];
  roots: FolderHit[];
  separator: string;
  parent?: string;
  home?: string;
};
function FolderPicker({ value, change }: { value: string; change: (v: string) => void }) {
  const [open, setOpen] = useState(false);
  const { data, error } = useQuery<Results>(
    open ? "/api/folders?q=" + encodeURIComponent(value) : undefined,
    0,
    180,
  );
  const browse = (path: string) => {
    const sep = data?.separator || "/";
    change(path.endsWith(sep) ? path : path + sep);
    setOpen(true);
  };
  return (
    <div
      className="folder-picker"
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) setOpen(false);
      }}
    >
      <label htmlFor="folder">Project folder</label>
      <div className="field">
        <FolderOpen />
        <input
          id="folder"
          autoComplete="off"
          value={value}
          onChange={(e) => {
            change(e.target.value);
            setOpen(true);
          }}
          onFocus={() => setOpen(true)}
          onClick={() => setOpen(true)}
          placeholder="Use Bro’s current folder"
          onKeyDown={(e) => {
            if (open && e.key === "Escape") {
              e.preventDefault();
              e.stopPropagation();
              setOpen(false);
              e.currentTarget.blur();
            }
          }}
        />
        {value && (
          <IconButton
            title="Clear folder"
            onClick={() => {
              change("");
              setOpen(true);
            }}
          >
            <X />
          </IconButton>
        )}
      </div>
      {open && (
        <div className="folder-pop pop">
          <div className="row">
            {data?.parent && (
              <IconButton title="Up a folder" onClick={() => browse(data.parent!)}>
                <ArrowUp />
              </IconButton>
            )}
            {data?.home && (
              <IconButton title="Home" onClick={() => browse(data.home!)}>
                <House />
              </IconButton>
            )}
            {data?.roots?.map((r) => (
              <button type="button" key={r.path} onClick={() => browse(r.path)}>
                {r.name}
              </button>
            ))}
            <button type="button" className="push" onClick={() => setOpen(false)}>
              {value ? "Use this folder" : "Done"}
            </button>
          </div>
          <ErrorLine error={error} />
          <div className="folders scroll">
            {!data && !error && <p>Looking for folders…</p>}
            {data && !data.folders.length && <p>No matching folders</p>}
            {data?.folders.map((f) => (
              <div className="row" key={f.path}>
                <button
                  type="button"
                  className="grow"
                  onClick={() => {
                    change(f.path);
                    setOpen(false);
                  }}
                >
                  {f.icon ? <ProjectMark project={f} /> : <Folder />}
                  <span className="stack">
                    <b>{f.name}</b>
                    <small>{f.path}</small>
                  </span>
                </button>
                <IconButton title={"Browse " + f.name} onClick={() => browse(f.path)}>
                  <ChevronRight />
                </IconButton>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
type LauncherProps = {
  profiles: Profile[];
  project?: Project;
  onStart: (s: Session) => void;
  close?: () => void;
  addProject?: (p: Project) => void;
};
export function Launcher({ profiles, project, onStart, close, addProject }: LauncherProps) {
  const [cwd, setCwd] = useState(project?.cwd || "");
  const [name, setName] = useState("");
  const [search, setSearch] = useState("");
  const [profileId, setProfileId] = useState(profiles.find((p) => p.agent)?.id || profiles[0]?.id);
  const [permission, setPermission] = useState("default");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [shell, setShell] = useState("");
  const [args, setArgs] = useState("");
  const available = profiles.filter((p) =>
    [p.label, p.description, p.agent].some((v) => v?.toLowerCase().includes(search.trim().toLowerCase())),
  );
  const selected = available.find((p) => p.id === profileId) || available[0];
  async function submit() {
    if (busy) return;
    setBusy(true);
    setError(undefined);
    try {
      const folder = cwd.trim();
      if (addProject)
        addProject(await send<Project>("/api/projects", { name: name.trim() || undefined, cwd: folder }));
      else {
        const custom = selected.group === "shell" && shell.trim();
        onStart(
          await send<Session>("/api/sessions", {
            profileId: custom ? undefined : selected.id,
            title: name.trim() || undefined,
            cwd: folder || undefined,
            projectId: project?.cwd === folder && !project.id.startsWith("folder:") ? project.id : undefined,
            permission: selected.agent ? permission : undefined,
            shell: custom || undefined,
            args: custom ? args.split("\n").filter(Boolean) : undefined,
          }),
        );
      }
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <form
      className="launcher"
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <FolderPicker value={cwd} change={setCwd} />
      {!addProject && (
        <>
          <div className="profile-header">
            <b>Run with</b>
            {profiles.length > 5 && (
              <div className="field small">
                <Search />
                <input
                  aria-label="Find a profile"
                  placeholder="Find a profile"
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                />
              </div>
            )}
          </div>
          <div className="profiles scroll">
            {available.map((p) => (
              <button
                key={p.id}
                type="button"
                aria-pressed={selected?.id === p.id}
                onClick={() => setProfileId(p.id)}
              >
                <Agent agent={p.agent || p.id} />
                <span className="stack">
                  <b>{p.label}</b>
                  <small>{p.description || p.shell}</small>
                </span>
                {selected?.id === p.id && <Check className="push gold" />}
              </button>
            ))}
            {!available.length && <p>No matching profiles</p>}
          </div>
        </>
      )}
      <div className="row options">
        <label className="grow">
          {addProject ? "Project name" : "Session name"}
          <input
            placeholder={addProject ? leaf(cwd) || "Folder name" : "Automatic"}
            value={name}
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        {!addProject && selected?.agent && (
          <label>
            Permissions
            <select value={permission} onChange={(e) => setPermission(e.target.value)}>
              <option value="default">Default</option>
              <option value="auto">Auto</option>
              <option value="skip">Skip all</option>
            </select>
          </label>
        )}
      </div>
      {!addProject && selected?.group === "shell" && (
        <details>
          <summary>Custom shell</summary>
          <label>
            Executable
            <input placeholder={selected.shell} value={shell} onChange={(e) => setShell(e.target.value)} />
          </label>
          {shell && (
            <label>
              Arguments
              <textarea
                placeholder="One argument per line"
                value={args}
                onChange={(e) => setArgs(e.target.value)}
              />
            </label>
          )}
        </details>
      )}
      <ErrorLine error={error} />
      <footer>
        {close && (
          <button type="button" onClick={close} disabled={busy}>
            Cancel
          </button>
        )}
        <button className="primary" disabled={busy || (addProject ? !cwd.trim() : !selected)}>
          {busy ? "Opening…" : addProject ? "Add project" : "Start session"}
          <CornerDownLeft />
        </button>
      </footer>
    </form>
  );
}
