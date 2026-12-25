# Agent insights: why it's waiting, recaps, files it touched or sent, llmtrim

This doc covers four features, inspired by the herdr plugins named in brackets:

* **why it's waiting** (herdr-island)
* **recap** (herdr-recap)
* **files the agent touched** (herdr-openr)
* **files it sent you** (herdr-shelf)

All four come from one source: tailing each live agent pane's transcript. There are no
hooks and no changes to the user's Claude or Codex settings. The fifth feature, optional
request compression (llmtrim), lives in bro-proxy.

## 1. Binding a live pane to its transcript (bro-core)

* **Claude.** Read `<CLAUDE_CONFIG_DIR>/sessions/<pid>.json` (`{ sessionId, cwd }`), using the
  pid of the claude process bro spawned. Then use `sessions::find_in_profile(id)` to get
  `projects/<slug>/<id>.jsonl`. Re-check every ~5 s, because `/clear` and `/resume` switch
  the id. If that fails, fall back to `sessions::latest_for(Claude, profile, cwd, pane_started - 5s)`,
  skipping any session another running Claude's session file names: in a folder where another
  Claude is mid-turn, its transcript is the newest. A transcript found this way is only a guess.
  Once Claude writes its own session file, a guess that isn't that session is dropped, and the
  pane shows nothing until its session writes a transcript.
* **Codex.** Use `latest_for(Codex, profile, cwd, pane_started - 5s)`, counting only rollouts
  created since then. An older one that's still being written belongs to another Codex. For a
  resume, use `find_in_profile(id)`. Re-check until it is found, then every ~15 s.
* **Pi and omp** get nothing for now, and their insights stay empty.

## 2. Tailing (bro-core `sessions::live`)

The reader is incremental. It keeps a byte offset and a partial-line buffer, and resets
if the file shrinks or is replaced. The first read looks at the last 4 MB only. Focus mode's
conversation reads a longer transcript from its start (`Conversation::history`, up to 256 MB,
about 1 ms per MB): most of a long session is tool output and pictures, so its last 4 MB can
hold just its last few items. The pictures, videos, sounds and PDFs from before those 4 MB
are read back too (`AgentFacts::media_history`, up to 256 MB, parsing only the lines that name
media or open a tool call): a Codex session that makes pictures carries each one as megabytes of
base64, so its last 4 MB soon holds none of them. None of it blocks the TUI thread. It produces
`AgentFacts`:

* **`sent`**, deduped by path, newest first. A file sent again keeps the caption it had.
  * Claude: successful `SendUserFile` calls. Prefer `toolUseResult.attachments[]`, which
    gives `path`, `size`, `isImage` and `media_type`. Otherwise use `input.files[]` when it
    is a real array. Skip `is_error` results. Keep the caption and time.
  * Codex: a generated picture, from an `item_completed` item with a `savedPath` (the
    `Extension` item of kind `image_gen.generation`; older builds' `saved_path`). The pictures
    it worked from (`inputImages[].path`) are `read`.
  * Both: a picture, video, sound or PDF that a reply names by its path and that exists.
    Codex links them as `[Before and after](/F:/x/compare.png)`, with a slash before the drive.
    A Markdown link's words become the caption. Relative paths resolve against the session's cwd.
* **`touched`**, newest first and deduped by path. Each entry has a kind: `edit`,
  `write`, `create`, `delete`, `move` or `read`.
  * Claude: Edit, MultiEdit and Write use `file_path`. NotebookEdit uses
    `notebook_path`. Read uses `file_path` plus `offset`, which becomes the line.
    Results with `is_error` are skipped. A Write whose result has `type:"create"`
    is `create`.
  * Codex: `event_msg` items `item_completed` with `type:"FileChange"` and
    `status:"completed"`. Each key of `changes` is a path with `add`, `update` or
    `delete`, and a non-null `move_path` means `move`. Reads come from
    `CommandExecution.parsed_cmd[].type=="read"` and its `path`. The fallback is the
    older stock format: `custom_tool_call name:"apply_patch"` with `*** (Add|Update|Delete) File: <path>`
    lines, or `patch_apply_end`. Pictures it looked at come from `ImageView` items (a `file:///`
    path), an older build's `view_image` call or its `view_image_tool_call` event.
  * Media a command or tool made, either agent. A picture, video, sound or PDF named in a tool
    call's command or output counts as `create` or `write` when the file was created or changed
    after the call began (with 2 s of slack). A copy keeps its source's modified time but has a
    new created time. This covers Claude's Bash, MCP tools and subagents, and Codex's
    `CommandExecution` (command and `aggregated_output`, against its `cwd`) and `McpToolCall`
    items. A file the call only read or listed is older than the call, so it doesn't count.
  * Paths are read however an agent spells them: `file://` URLs, `/C:/x`, MSYS `/c/x`, `~/`,
    and doubled separators from inside quoted strings.
* **`pending`**: the last tool call that has no result yet. Its reason text follows
  herdr-island:

  | Tool call | Reason text |
  |---|---|
  | Bash | `Bash: <description \|\| command>` |
  | Edit, Write, Read, NotebookEdit | `Edit: <basename>` (tool name, colon, basename) |
  | AskUserQuestion | `Question: <questions[0].header \|\| question>` |
  | ExitPlanMode | `Approve the plan?` |
  | `mcp__srv__tool` | `MCP: tool` |
  | anything else | the tool name |
  | Codex `request_user_input_async` | `Question: <questions[0].title>` |

  Reasons are truncated to 80 characters with `…`.
* **`asked`**: set when the turn ended on a question (attention-queue's rule). It looks
  at the last ~700 characters of the final assistant text. A line ending in `?`, or
  "let me know / confirm / which / should I / want me to / up to you", counts. Text in
  quotes or code blocks is ignored. The value is that line, trimmed to 80 characters.
* **`away_summary`**: the newest `{"type":"system","subtype":"away_summary","content"}`
  record, with its timestamp.
* **`last_assistant`**: the first sentence or line of the last assistant text, up to
  160 characters, with its timestamp.
* **`last_activity`**: the newest record that has a `timestamp`.

## 3. Attention and recap (bro-tui owns the policy)

* **Status** stays as it is today: screen-based, from `Term::scan`.
* **Why it's waiting** applies when status is *needs you*. The reason is
  `pending.reason`, else the screen prompt title (`input_context().prompt.title`, via
  the bridge's `prompt::detect_prompt` on the pane screen), else `asked`, else none.
  When status is *done*, the reason is `asked` if present. Otherwise there is none.
* **Recap**, first match wins:
  1. `away_summary` when it is newer than `last_assistant` (free; Claude wrote it).
  2. A cached generated recap whose transcript size and mtime are unchanged.
  3. `last_assistant`, labelled source `last-message`.
* **Generated recap**. This is setting `[insights] generate_recaps`, default `true`.
  It applies to Claude panes only, and runs once per wait when all of these hold:
  * the pane is *done* or *needs you*
  * it has stayed in that same state, unseen (not the focused pane), for 180 s
  * there is no fresh `away_summary`

  It runs `claude -p --resume <sid> --fork-session --no-session-persistence --output-format json /recap`
  in the session's cwd, with the pane's env (`CLAUDE_CONFIG_DIR` and so on) and
  without bro's `BRO_*`. Other limits:
  * Only one runs at a time globally. The timeout is 120 s.
  * These results count as failures: `is_error`, an empty result, or text starting
    "Nothing to recap", "Couldn't generate", or "Recap cancelled".
  * The cache is `~/.bro/recaps/<sid>.json`, written atomically:
    `{ text, at, size, mtime, cost_usd }`.
  * Cost is about 2¢ per recap. It runs while the prompt cache is warm.
* **TUI sidebar**. Live rows get a muted second line when there is something to say:
  `⏸ <reason>` when the pane needs you, otherwise `↳ <recap>`, truncated to the row
  width. Rows with nothing to say stay one line.
* **Card back** (`bro-tui` `card.rs`). Alt+double-click a session, or press alt+i (prefix d),
  and its card turns over (a 280 ms squash). Alt+I (prefix D) turns every session on screen
  over 45 ms apart, or all face up when they already are. The back is drawn from memory every frame, so it's ready at once
  and stays current:
  * the title: your name for it, else Claude's `custom-title` / `ai-title`, else the header's
  * the login, folder, `gitBranch` and how long the pane has been open
  * the state, with the pending call while working or the waiting reason
  * the latest prompt (`prompt`) and the plan (`TodoWrite` todos, Codex `update_plan`)
  * the recap, or the last reply in full (`reply`), and the files it changed
  * its links (`urls`: http(s) addresses in your prompts, its replies and its command output,
    plus any on the pane's screen, such as a dev server started in a shell). Local ones are
    checked off the UI thread (`devprobe`: a 150 ms connect every 2 s while shown), and
    running dev servers are listed first. Clicking a link opens it; clicking a file opens
    the preview.
  * The **summary screensaver** (`summary_screensaver_secs`, Settings → Summary screensaver,
    off by default) turns every session on screen over after that long with no input. The
    next key, click, scroll, mouse move or return to the window turns them back. A key or
    click that wakes it does nothing else, and cards you turned over yourself stay over.
  Typing into the pane, or alt+double-clicking again, turns it face up. The program keeps
  running and sized underneath and gets no mouse while the card is turned over. This is
  the same zero-cost approach as tmux session pickers that show Claude's own title with
  a last-prompt fallback.
* **Notifications**. The "needs input" body becomes the reason, falling back to the old
  text. The "finished" body becomes `asked`, else the recap, else the old text.

## 4. Bridge contract (bro-bridge)

`TerminalSessionSummary` gets these optional, camelCase fields. They are omitted when
empty and published through the existing `session` and `sessions` events:

```json
"attention": { "state": "blocked" | "done" | "working" | "idle", "reason": "Bash: npm publish", "since": "…Z",
               "timer": { "total": 30, "closesAt": 1798177119267 } },
"recap": { "text": "…", "at": "…Z", "source": "claude" | "generated" | "last-message" },
"agentFiles": { "sent": 2, "touched": 14, "updatedAt": "…Z" }
```

The Rust API is `Bridge::set_insights(id, SessionInsights { attention, recap, files })`.
`attention.notice`, when present, is `{ eventId, kind: "input" | "finished", unread, enabled }`.
It describes an attention event independently of live `attention.state`: a checked prompt stays blocked until
it is answered. `POST /api/sessions/{id}/seen` with `{ "eventId": "…" }` checks exactly that event and returns
the session summary. Receipts publish to connected viewers and reach the owning app without moving its focus.
Old receipts and late host snapshots cannot check a new event or restore an already checked event.
`attention.timer` is the clock on Claude's question (the mod's question timer): the seconds it had, and either
`closesAt` (epoch ms) while it runs or `pausedAt` (seconds left) while you answer. It names a moment, so it
doesn't change every second and each client counts down by itself.
`POST /api/sessions/{id}/dismiss` puts away what the session asks without answering it. Its `attention.state` then
reads `idle`, with no reason, limit or timer, until it asks something else. The owning app keeps dismissals in
`~/.bro/v2-dismissed.json`.
When a provider limit stops a turn, `attention.state` is `blocked` and its optional
`limit` object carries `title`, `message`, and `retry` (when the provider supplies one).
Focus view shows that warning in place of thinking, including the provider's reset or
retry wording. A near-limit percentage is informational and leaves the working state
alone. New work clears the warning; Bro does not inject auto-resume input while the
harness is already retrying.

It is a no-op for unknown ids. It publishes only when something changed, debounced to
≤ 2/s per session.

`GET /api/sessions/{id}/agent-files` returns at most 200 entries per list, newest first:

```json
{ "sessionId": "…", "transcript": "C:\\…\\abc.jsonl",
  "sent":    [ { "path": "F:\\…\\chart.png", "relativePath": "out/chart.png", "caption": "…", "at": "…Z", "mimeType": "image/png", "isImage": true } ],
  "touched": [ { "path": "…", "relativePath": "src/app.rs", "kind": "edit", "at": "…Z", "line": 42 } ] }
```

The Rust API is `Bridge::set_agent_files(id, AgentFiles)`. It stores the lists, and the
counts go into `agentFiles` in the summary.

* `relativePath` is computed with `file_preview::resolve_path`. It is absent when the
  path is outside the roots.
* Paths outside the roots are still listed. They are previewable only if the resolver
  allows them.
* A session with no data returns `{ sent: [], touched: [] }`. An unknown session
  returns 404.

`GET /api/sessions/{id}/conversation[?since=<rev>&limit=<n>]` is the session as the
desktop's focus mode reads it (`bro_core::sessions::conversation`), built from the same
transcript and tailed per session: the first request reads the whole conversation, each one
after only the new bytes. The phone's chat view polls it:

```json
{ "rev": "3.120", "ready": true, "harness": "claude", "model": "claude-opus-5-5", "effort": "high",
  "cwd": "F:\\…", "branch": "main", "thought": { "text": "Planning the fix", "at": 1761… }, "total": 230,
  "items": [
    { "kind": "you", "key": "you:1761…", "text": "…", "images": 0, "pictures": [], "command": false, "at": 1761… },
    { "kind": "said", "key": "said:1761…", "text": "markdown…", "at": 1761… },
    { "kind": "did", "key": "did:toolu_…", "steps": [ { "id": "toolu_…", "kind": "edit", "label": "Edited live.rs",
        "detail": "crates/…/live.rs", "state": "done", "added": 14, "removed": 3, "line": 120, "at": 1761… } ] },
    { "kind": "note", "key": "note:worked:1761…", "note": "worked", "text": "4m 5s", "at": 1761… } ] }
```

* `items` holds the latest `limit` (default 150, at most 400) of `total`. Keys stay
  with their items as the conversation grows.
* The desktop's notes that a subagent reported back aren't sent: the apps don't know them
  yet. Subagents themselves (`bro_core::sessions::subagents`) aren't served yet either, nor are
  the background tasks a session leaves running (`bro_core::sessions::tasks`).
* A step's `kind` is one of read, edit, create, delete, run, search, web, agent, plan, ask,
  send or other. Skills and MCP tools stay `other` for older apps and add `"family": "skill"`
  (the label names the skill) or `"family": "mcp"` (`detail` names the server). A Codex
  change to several files lists one path per line in `detail`.
* Codex panes are bound to the rollout their own processes hold open (Windows asks the
  Restart Manager, Linux reads `/proc`; see `bro_core::sessions::holders`), so two Codex
  sessions in one folder never show each other's conversation. Where that can't be told,
  bro falls back to the folder's newest rollout.
* `?since=` with the current `rev` answers `{ "rev": …, "unchanged": true }`.
* Before bro binds a transcript: `{ "rev": "0", "ready": false, "total": 0, "items": [] }`.
  bro tells the bridge which transcript a session has again whenever a session is announced
  to it, so a bridge that starts after the window's sessions attach still has every one.
  An unknown session returns 404 with a message; a host without the route returns a bare
  404, and clients show the terminal instead.

## 5. Clients

* **Session lists** (web sidebar and mobile sessions screen) show the reason
  (`⏸ …`) or recap (`↳ …`) as a muted second line.
* **The session view** gets an "Agent files" button with a count badge (sent + touched).
  It opens a list with two sections: **Sent to you** (shelf, with caption and image
  thumbnail when `isImage`) and **Touched** (kind icon, relative path, time-ago). Tapping
  an item opens the existing file preview at `line`.
* Clients refetch `agent-files` when the panel is open and `agentFiles.updatedAt`
  changes. Older hosts return 404 for that route, and the button is hidden.

## 6. llmtrim (bro-proxy, optional)

### Settings

Settings live in `v2.toml`:

```toml
[proxy]
trim = false            # off by default
trim_route_native = true
trim_level = "safe"     # or "lossless"
```

* **Turning it on:** use the palette's "compress requests (llmtrim) on / off" (`toggle_trim`) or press `c`
  in the Proxy view. The change applies to the running proxy at once (`ProxyHandle::set_trim`).
* **Native routing:** while trim is on and the proxy runs, newly launched native Claude logins and Codex
  logins are routed through bro-proxy as their own login: `claude:<p>` becomes `ClaudeOAuth`, and
  `codex:<p>` becomes `ChatGptCodex`. This is the same path pool and other-login launches use.
  `CLAUDE_CONFIG_DIR` / `CODEX_HOME` are unchanged, so transcripts stay put. Claude's model slots aren't
  pinned. Running sessions are unaffected.

### Dependency

`llmtrim-core =0.13.7` (MPL-2.0), with default features off: no tree-sitter, tiktoken or image.
It turns on serde_json `arbitrary_precision` (and `preserve_order`, which bro already used) for the
whole binary. The full workspace test suite passes with both on.

### Levels

Every lossy or behaviour-changing stage is off: `auto`, output shaping, tool selection, tool trimming,
schema minify, n-gram, retrieve, skeleton, json_crush, base64, the cache stage, images, and exact-line
dedup (which also merges non-adjacent lines).

* **safe**: tool output loses ANSI escapes and carriage-return progress frames, which is what a terminal
  would show. Toolout runs with `min_lines = MAX`, so it never drops a line.
* **lossless**: also does JSON minify and columnar (TOON) arrays. The agent then sees minified JSON.

### Mechanics

* **Where it runs:** on the inbound JSON, before translation and dispatch, and also on `count_tokens`.
  It runs in `spawn_blocking`, and bodies over 16 MB are skipped.
* **Never worse:** errors pass the original through, a result that isn't smaller forwards the
  original, and an unchanged body goes out as received.
* **Turn memo:** keeps every earlier message byte-identical across turns. Entries are recorded only
  after the upstream accepted the request. The memo salt includes a hash of the request's original
  system/instructions/tools. A changed envelope (an MCP server connecting, a model switch) therefore
  starts cold, instead of llmtrim's first-message-keyed envelope replay putting the old tool list back.
* **Reporting:** `ProxyEvent.trim_tokens_before/after` hold llmtrim's estimates. The Proxy view adds a
  "saved" column (`—` when it didn't run) and a total.

### Measured savings

Measured on a request rebuilt from a real 163-message Claude Code transcript (71 tool results), with
`measure_fixture` (ignored test). Rows marked "not used" are llmtrim's lossy presets, which bro never
enables, shown for comparison only:

| shape | safe | lossless | agent (not used) | aggressive (not used) |
|---|---|---|---|---|
| Claude Code (cache markers) | 0.00 % | 0.00 % | 0.00 % | 0.00 % |
| same conversation, no markers (Codex / Pi shape) | 0.01 % | 0.02 % | 7.6 % | 43 % |

* **Claude Code:** caches its whole history, so there is almost nothing safe to compress. Real Claude
  Code tool output is also already free of ANSI.
* **Overhead:** about 30–65 ms of CPU per 120k-token request.
