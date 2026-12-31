# Focus View rules

What Focus View supports and where each rule lives. Keep this file current when any of it changes.
User-facing behaviour is described in full in `docs/gui.md` ("Focus mode").

## Surfaces

| Surface | Code | Gets its data from |
|---|---|---|
| Desktop GUI | `crates/bro-tui/src/focus.rs` (state), `app/focus.rs` (keys), `app/gui/focus/` (drawing) | `Conversation` in process |
| Desktop GUI, a session on another computer | the same, with `panes/far.rs` for what is asked of that computer | that computer's bridge JSON, read back into a `Conversation` by `crates/bro-bridge/src/link/talk.rs` |
| Phone | `F:\bro-cli-mobile\src\components\focus/`, `lib/conversation.ts`, `useConversation.ts` | bridge JSON |
| Web | `crates/bro-bridge/web-client/src/` (`Pane.tsx`, `Focus.tsx`, `model.ts`) | bridge JSON |
| Terminal UI | not supported | |

Only Claude Code and Codex sessions have a Focus View. Pi, omp, Antigravity, shells, a queued resume and a failed start keep their terminal (`focusable` in `app/focus.rs`).

## Web workspace

- A project has a tab for each session. **All** tiles its sessions. **Focus** and **Terminal** change the current pane only. A shell opens directly in the terminal. Each visible terminal subscribes to its own WebSocket slot and releases it when hidden.
- Each session keeps its unsent text, attachments, prompt history and view choice while you switch tabs. They live in the page until you reload or disconnect. Enter sends, Shift+Enter adds a line, and Up in an empty draft recalls prompts.
- Web reads the latest 80 conversation items, with earlier items available in batches of 80. Ctrl+F or Command+F filters the retained chat, including tool details, or searches the terminal scrollback. Escape closes search.
- A question from `input-context` takes the place of the draft. Answers carry the prompt ID. Web also sends `guardPrompt: true` to `compose` so the bridge checks again before accepting a draft. A rejected draft stays in place.
- File links and step paths open a session file preview. Markdown replies render without embedded HTML. Model and thinking choices use the desktop's `focus-controls` endpoint.

## Sessions on another computer

When the window is on [another computer](docs/justconnect.md#switch-to-another-computer), its sessions have the same Focus View as local ones. Everything they need comes over the account connection, from endpoints the phone already uses.

- `Talk` reads up to 400 items once, then the newest 60 each time `rev` moves. 60 is how far back `Conversation::find_step` can still change a step: change one and change the other. An answer that no longer reaches what is held is read again in full. Items that didn't change keep their `Arc`, so only the new ones are laid out.
- A session on screen is asked about every 0.9 seconds, one out of sight every 30.
- Replies go through `compose` with `guardPrompt`, so a question that came up a moment earlier isn't answered by the message's Enter: the message comes back as not sent. Model and thinking go through `focus-controls`, and the `/` list is that computer's. Nothing is typed into the far terminal to read any of these (`focus_settle` skips far panes).
- Pictures are copied from the other computer the first time they are drawn, into a temporary folder that goes with the window's hold on that computer. They are never matched against pictures pasted here (`not_yours`). File links open that computer's file in the preview, without the editor and folder buttons.
- Not offered there: an app's own page inside a step (the step shows instead), a subagent's full conversation (its current activity or result shows), recaps, and new Quips.

## Pipeline

1. **Parse** — `crates/bro-core/src/sessions/conversation.rs` reads transcript records one line at a time (`Conversation::ingest`). Claude and Codex have separate readers; Codex `item_completed` events win over `response_item`s once one is seen.
2. **Word** — `conversation/wording.rs` turns tool calls into labels.
3. **Follow** — `sessions/subagents.rs` (`Follower`) reads each subagent's own transcript; `sessions/tasks.rs` tracks background tasks.
4. **Serve** — `crates/bro-bridge/src/conversation.rs`: `GET /api/sessions/{id}/conversation?since=<rev>&limit=<n>`.
5. **Present** — status lines, summaries and layout, written once in Rust (desktop) and once in TypeScript (phone/web).

Desktop keeps narration labels and pasted-picture matches across frames. When a transcript changes, it refreshes the affected turn and the turns after it. Switching conversations or changing the gallery refreshes picture matches.

## Conversation model

| Item | Meaning | Rules |
|---|---|---|
| `You` | what you sent | Harness wrapping stripped (`CLAUDE_NOISE`, `CODEX_NOISE` in `sessions/describe.rs`). Slash and `!` commands kept as typed, `command: true`. Pictures counted, paths kept when known. |
| `Said` | the agent's words | Markdown as written; adjacent text blocks joined. |
| `Did` | tool calls between two `Said` | One `Step` per call, in order. |
| `Note` | `interrupted`, `compacted`, `error`, `worked`, `subagent` | See Notes. |

Left out: thinking text, tool output, injected context. Kept: the latest reasoning heading (`thought`, Codex), model, effort, cwd, branch, harness version.

Limits: 400 items kept (`ITEMS_MAX`), step label 90 chars, step detail 600 chars, 200 subagents and 100 tasks remembered, 64 subagents followed.

## Steps

- Kinds: `read edit create delete run search web agent plan ask send skill mcp other`. States: `running done failed`.
- A step carries `label`, `detail` (full command, path or query), lines `added`/`removed`, `line`, time, and an MCP app when its server gave the result a page.
- Labels (`wording.rs`): a skill by its name ("Generate voice"); an MCP tool as "what · to what" with the server in `detail`; common shell commands by what they did (git, cargo, js runners, gh, docker, scripts); known names keep their spelling (`SPELLED`).
- Run summary: one step shows its own label. A running step shows `label…`, then `label · 1m 05s` after 5s (only while the agent works). Otherwise counts joined by ` · ` in the order first seen: "Read # files", "Changed # files" (edit, create, delete), "Ran # commands", "Searched # times" (search, web), "Checked in with subagents # times", "Used <server>", "Used # tools". A skill always leads.
  - Desktop: `summary` in `gui/focus/mod.rs`. Phone: `stepsSummary` in `lib/conversation.ts`.

## Status

| Rule | Behaviour |
|---|---|
| Mood | Working, Blocked ("Needs you", or "N questions waiting" for Codex queued questions), Done (shown 8s after a turn ends), Idle (nothing shown). A usage limit forces Blocked and shows the limit's title. An ask you dismissed reads "Waiting", muted, and nothing else marks the session until it asks something else. |
| Question clock | Claude's question timer (`attention.timer`): `23s`, `1:05` from a minute up. It counts down beside "Needs you" and over the choice: "Claude decides in 1:28", or "Paused at 1:14 while you answer". Desktop and web show it; the phone app doesn't yet. |
| Thinking | The agent's own heading while it is the newest thing; else "Thinking" (under 12s), "Still thinking" (12–44s), "Deep in thought" (45s+). Time appended from 12s. |
| Doing | The running step's label, with time from 5s; else the thinking line. |
| Background work | Turn over but subagents or tasks still running reads as Working: "2 subagents working", a lone task's "title · time", "2 background tasks running", "1 subagent and 2 tasks working". |
| Clock | `42s`, `1m 05s`, `1h 02m`. |

Desktop: `mood_of`, `thinking`, `doing`, `header_status` in `gui/focus/mod.rs`, `working` in `gui/focus/subagents.rs`. Phone: `focusMood`, `thinkingLine`, `doingLine`, `backgroundWorkLine` in `lib/conversation.ts`.

## Notes

- `interrupted` → "Stopped". `compacted` → "Earlier conversation summarised". `error` → its text, or "The turn stopped on an error".
- `worked` → "Worked 4m 5s", only for turns of 20s or more.
- `subagent` → "<title> finished" where the agent heard back. Desktop only.
- `/model x` and `/effort y` messages read as "Now on Opus 5.5" and "Thinking high" (`setting` / `settingLine`).

## Replying

- Sent messages show at once from the draft (`Draft.sent`) until the transcript holds them (`holds`: same words or containing them, whitespace aside), for at most 15 minutes.
- Captions: "Sending…", "Waiting for the agent…", "Queued · waiting for the agent", "Not sent · check the terminal". Phone: "Goes in when Claude is ready" while it starts, "Not sent" with **Send again** when the host typed nothing, and "Not picked up yet" when an idle agent still doesn't have it after 45 s.
- Pictures hold their place in the text with an invisible token (U+E0100–E01EF); deleting the token moves the picture to the end.
- `/` lists the agent's commands. Commands that open their own screen (`opens_screen`) show the terminal while in use.
- On the phone, type `/` or tap the slash beside the draft. Recent commands in this folder come first. Tap a command to insert it, add any arguments, then tap Send. In an empty chat draft or a bare slash query, the built-in `/model` and `/effort` open the pickers. Hold either to insert it as text.
- `:` lists the Quips that match, then **New…** (`gui/focus/quips.rs`). New… opens the Quip editor with the typed shortcut filled in; saving puts the new Quip in the draft where the query was, and Esc goes back to the draft. With nothing matching, New… is click-only so Enter still sends.
- Up on an empty box recalls earlier messages. Esc on an empty box stops a working agent.

## Desktop dictation

- In a Focus View reply box, the microphone or Ctrl+Shift+D (Command+Shift+D on macOS) starts dictation. If dictation is off, Bro opens Settings → Voice at **Dictate with OpenAI**.
- The voice controls show a timer, microphone levels, Cancel, and Finish in one pill. With **Transcribe while recording** enabled, Bro streams audio to OpenAI and previews the transcript above the draft. A lost realtime connection falls back to transcribing the completed recording.
- Finish inserts text at the caret or over the selection captured at the start. Bro keeps attachments added during recording and inserts after the selection if the draft changed.
- Escape or Cancel discards the take. Send finishes the take and sends the combined draft after insertion. If a choice appears before then, the text stays in the draft.
- The recording belongs to the original session. Closing that session or turning off transcription cancels it. Dictation and optional cleanup run in the desktop app with the configured OpenAI key.
- In a native agent terminal, the microphone moves to the session header. Pi, omp, Antigravity, and the Claude Code or Codex terminal can receive the transcript in the CLI's prompt. The CLI owns its editor and selection.

## Desktop breadcrumbs

- When one chat fills the workspace, its working folder and Git branch sit beside the chat title in the session header, on the same row as the session controls. The breadcrumb trail shortens from the middle as space runs out.
- Hover the trail for the full path. Clicking it opens the working folder when Bro can resolve it.
- The session header can open Focus View or return to the terminal. Split chats and headers with too little room keep the folder line inside the conversation.
- On desktop, clicking the branch in the header or conversation opens the branch and worktree picker. The Git button and Ctrl+Shift+G open the changes panel. It uses the session’s launch folder and keeps linked worktrees separate. Live Git status supplies the focused session’s branch once available.
- While the Git panel has the keyboard, text and paste go to its active field and the conversation caret stays hidden. Click the conversation to return to the draft. A Git confirmation stays with its checkout and is dismissed when you switch to another checkout.
- In the desktop Git panel, a blank commit message asks Bro’s subscription proxy for a draft based on the staged changes. The confirmation shows the draft before any commit, push or pull request. **Edit** returns it to the message field. Shift+Enter adds a line. Closing the panel or changing checkouts dismisses a pending draft.

## Desktop pane sizing

- In a project's grid, the layout icon sits at the right end of the session tabs or in the title row when the tabs are hidden. It shows the layout a click will open.
- **All sessions** has a bar over its sessions with the time filter (4h, 8h, 24h, 48h, 1w, All), how many of them it shows, and the **List**, **Grid** and **Full width** switch. The bar shares the title row when there's room and takes a row of its own when there isn't.
- The time filter decides which sessions are on screen in **Grid** and **Full width**. The focused session stays, with its draft, however long ago it was used. Going to a session outside the filter brings it in.
- Grid keeps sessions from the same project and agent together. Each session has its own header. A divider marks only the boundary between groups. Groups have no outer frame or heading.
- In **Grid**, session cards keep at least 360 × 280 logical pixels. A narrower workspace uses one column at the available width. Extra rows scroll vertically. The same limits apply to splits, which can stack temporarily when the window narrows.
- **All sessions → Full width** puts the sessions in one column. The focused row shows its conversation and reply box, pending choice or terminal. Click another row to open it in place. Each session keeps its draft. Keyboard navigation brings the active input into view.
- The wheel over the active conversation or terminal scrolls that session. Over another session, a header or a gap, it scrolls the workspace. Shift+wheel anywhere over the panels and the scrollbar also move the workspace when it overflows.
- Ctrl+click the header, conversation, or reply box to grow the session. Ctrl+click it again to restore the layout, or Ctrl+click another session to grow that one. Ctrl+click on a conversation link still opens the link.

## Desktop search

- Ctrl+F (or Command+F on macOS) finds literal text in the active desktop pane, ignoring case. Enter and Shift+Enter move between matches and wrap around. Escape closes search.
- Focus View searches the full retained conversation, including earlier items and collapsed messages, code and tool steps. Finding an earlier match loads it into view. In a subagent's conversation, search uses that conversation's history.
- The terminal searches the screen and its retained scrollback, up to 10,000 lines. It searches a snapshot in the background and refreshes it as output changes.

## Choices

- Read from the live terminal screen, not the transcript: `bro_core::terminal_prompt::choice` (numbered single-select, and Claude's unnumbered lists that end in exactly "enter to confirm · esc to cancel"). Other interactive forms stay in the terminal.
- Desktop reuses prompt checks until output arrives or the terminal resizes. New output refreshes only the rows it touches. Scrolling through history leaves the live prompt alone. Bro checks the live screen again before sending a choice or opening queued questions.
- Desktop draws the options as buttons; keys go to the session's own menu. Phone gets the same choice from `crates/bro-bridge/src/prompt.rs` (plus `prompt/codex.rs`).
- A choice, and everything that says a session needs you, is amber. Red is for errors and for the last 5 seconds of a question's clock.
- A visible choice takes priority over the reply box; the draft is kept and never sent into a choice.
- When a phone or web client starts Codex or Claude in a folder it selected, Bro accepts the folder access prompt during startup. The agent saves the trust decision. Claude opens on "No, exit", so Bro moves to the option that says it trusts the folder and presses Enter only once the screen shows that option selected. A session started or typed into at the desktop is left alone.
- `compose` holds a message while an agent a phone or web client started is still coming up (`waitMs`, 12 s unless the client says). It never types into a startup or folder question: it answers 409 with `unsent: true`, and the phone keeps the message with **Send again**. `input-context.starting` says the agent isn't ready yet.
- The phone offers the terminal when an agent is waiting on something that has no card.

- On desktop, **×** hides a browser request in the current window, both in Focus View and in the workspace banner. Match the tab and request IDs so a new request on the same tab appears again. Leave the tab, viewer and agent alone. **Return control** and **Done** still tell the agent you finished.
- The phone’s **Browser needs you** banner opens the pending request for that chat and keeps the original browser tab through reconnects. **Return control** lets you finish from the banner without opening a viewer. Bro checks the tab and request IDs before dismissing it. An active viewer on another screen keeps control.

## Model and thinking

- Shown from the transcript's `model` and `effort`. A picked change shows at once and is typed into the session when it is free.
- Claude: `/model`, `/effort`. Codex: `/model <model> --reasoning=<level>` when its turn ends, 0.165+ only.
- Model list depends on what the session was launched on (`model_source` in `app/focus.rs`).
- Claude's list is the newest model of each family Anthropic lists for your Claude login (`GET /v1/models`, cached in `~/.bro/claude-models.cache.json`, asked again after 3 hours; `catalogue::claude_choices_from`). A new model shows on desktop and phone without an update. Bro's own list stands in until it has asked.
- Codex uses the session login's `models_cache.json` while Bro asks that login's app server for `model/list`. Bro checks for cache changes every 10 seconds while in use and queries Codex every 15 minutes or on refresh. A failed refresh keeps the last good list. Thinking shows the selected model's own levels and default. Before the first turn it uses Codex's recommended model.
- The phone can request `GET /api/sessions/{id}/focus-controls?refresh=true`. The response includes `defaultModel` and `catalogState` (loading, refreshing, ready, stale or unavailable for a Codex login). Model changes use a supported level on the new model.
- Phone: `GET/POST /api/sessions/{id}/focus-controls` → `app/focus/remote.rs`. Refused while a choice is showing.

## Subagents and background tasks

- Subagents: Claude's Agent tool (forks and background agents included) and Codex's spawned agents. States: `running done failed stopped`.
- Transcripts: Claude `<session>/subagents/agent-<id>.jsonl`; Codex its own rollout thread. Codex briefs are encrypted, so a Codex subagent shows its nickname and work, not its brief.
- Tasks: Claude Code only — `run_in_background` commands, Monitors, workflows. A task ends on a `<task-notification>` with a status, a `TaskStop`, a Monitor timeout, or when the session's process ends.
- Desktop: a card where each started, a strip over the reply box, and each subagent's own conversation in place (Esc or **Conversation** goes back).
- Phone: the strip only (`BackgroundWork.tsx`), with each subagent's current activity computed by the bridge.

## Media, apps and links

- On desktop, hover over a photo in the reply box and click **×** to remove it from the draft. When there’s room above the photo, the preview stays open as you move to **Open** or **Remove**. Removing a photo keeps the text, the other attachments and the original file.
- On the phone, the paperclip opens Photos, Files and clipboard images. With Photos access, a fresh screenshot offers **Add** and a separate dismiss action. No picture leaves the phone until selected. A failed upload stays with its draft for retry or removal. Send waits until every attachment is ready.
- The bridge streams uploads to disk under its own filenames (32 MB per image, 512 MB per video). In chat, images go into the CLI as before. Videos travel as quoted host paths with the caption so agents can use file tools. The phone displays these paths as playable attachments in the conversation. In a raw terminal, attaching inserts the path without pressing Enter.

- Pictures in messages and steps show as thumbnails; sound files show a card with waveform (`gui/focus/sound.rs`, `SoundCard.tsx`, `/api/sessions/{id}/waveform`).
- MCP Apps: a result naming a page (`_meta.ui.resourceUri` or `openai/outputTemplate`) renders that page under its step. Phone loads it from `/api/sessions/{id}/apps/{call}`. Not on Linux.
- Links and file paths open as in the terminal; a step about a file opens it at its line.

- The desktop conversation menu shows **Copy** when text is selected, **Paste**, and **Fork conversation** for the main conversation. Use the arrow keys and Enter to pick an action, or Esc to close the menu.
- **Fork conversation** is also in the session header and tab menus. Once Bro has loaded the history, it opens a new tab with a copy of the current Claude Code or Codex conversation. The original session keeps running.
- Right-click an agent session header, tab, or main conversation to set up or manage its Watchdog. An active Watchdog also offers Wake now when available and Pause or Resume.
- Desktop imported T3 themes use `messageSurface`/`messageForeground` for sent bubbles and
  `codeBackground`/`codeForeground` for code; terminal colors remain separate. Other themes keep the existing
  colors. Embedded browser CSS is retained on export but is never executed by the native renderer. The bundled
  Aurora Studio stylesheet has a hand-written native counterpart: palette-derived ambient gradients (one radial
  gradient quad per glow, never stacked rings: they redraw with every frame) and full
  rounded borders on messages/code. Its copy remains active under color edits while that stylesheet is unchanged.
- The floating theme editor previews unsaved palettes across the app. Its semantic inspector can target sent
  bubbles and code blocks without activating their links. A focused editor field takes typing/paste and hides
  the reply box's caret; Cancel restores the starting theme. These editor controls are desktop-only.

## Markdown replies

- On desktop, phone and web, a Codex file citation shows the filename. Select it to open the full path. Code examples keep the original citation text.

- Desktop and phone render CommonMark in native views. Reply prose and headings use the interface font. Code and tables keep the monospaced font. Hard line breaks, nested emphasis, reference links, ordered and task lists, block quotes, GitHub callouts, and aligned table columns keep their meaning.
- Desktop tables wrap text inside each cell. The tallest cell sets the row height. If the pane is too narrow for readable columns, each value appears under its column heading. Copying a selection across the grid puts tabs between cells and a new line between rows.
- A Markdown file link keeps the agent’s label and opens the destination at its line. Markup stays inert. Code fences preserve their text and use the file viewer’s syntax colors. The phone can copy a whole code block or show more lines without leaving the reply.
- Source transcripts stay intact. Desktop uses `gui/focus/markdown.rs` to adapt the parser and caches syntax colors for recently visible fences. The phone uses `src/lib/markdown.ts` for replies and file previews, keeps the source lines for file navigation, and reuses views for unchanged reply blocks as new text arrives.

## Wire contract (phone and web)

- `rev` changes whenever anything moved; `?since=<rev>` answers `{ rev, unchanged: true }`. Revs never repeat across bridge restarts.
- `limit` defaults to 150, capped at 400. A desktop on another computer asks for 400 once and then 60 (`link/talk.rs`). The phone pages 60 at a time; the desktop shows 80 and adds 80 per "Earlier".
- Item keys stay stable as the conversation grows (`you:<ms>`, `said:<ms>`, `did:<first step id>`, `note:<kind>:<ms>`, `#n` for repeats).
- `skill` and `mcp` steps go out as `kind: "other"` with `family: "skill" | "mcp"`, for older apps.
- `subagent` notes are not sent.
- TypeScript types in `lib/conversation.ts` are hand-written to match `to_json`.

## Known differences

| | Desktop | Phone / web |
|---|---|---|
| Thinking timer starts from | newest transcript record | newest item's time |
| Level "none" | "off" | "none" |
| Subagent cards, notes, own conversation | yes | no |
| Model name | `model_name` in `focus.rs` | `modelName` regex in `lib/conversation.ts` |
| New Quip from the `:` list | yes | no (`GET /api/quips` is read-only) |

## Changing a rule

1. Parsing or wording: change `bro-core/src/sessions/`, add a test there. Both surfaces pick it up.
2. For Status, Steps summary, Notes or Replying, check the desktop and phone functions named above and the web equivalents in `web-client/src/model.ts` and `Focus.tsx`. Rebuild the web bundle with `npm run build` in `crates/bro-bridge/web-client`.
3. Add new fields to `to_json` in `bro-bridge/src/conversation.rs` and to the types in `lib/conversation.ts` and `web-client/src/model.ts`. Keep older apps working.
4. Update this file.
