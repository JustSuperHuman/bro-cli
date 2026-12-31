# The desktop app

`bro` opens your workspace in its own window, on Windows, macOS and Linux. It's the same bro as `bro-cli` (the
terminal UI): the same sessions, sidebar, launcher, views, keys and background services, with the terminals drawn
on the GPU and a few things only a window can do.

```
bro                open it here (this folder becomes the current project)
bro F:\code\app    open it with that folder
bro --new          a second bro, even when one is running
bro --demo         realistic fake data, touching no accounts or settings
bro gui            the window even where bro would pick the terminal UI (over SSH, no display)
```

On Windows the Start menu's **bro** (`bro-app.exe`) opens it without a console window: pin it to the taskbar.
`bro` typed in a terminal hands the window to its own process, so your shell gets its prompt back.

If bro is already running, `bro` opens the folder there instead and brings that window forward. With `--new`
beside a running bro, the new window leaves the orchestrator, the phone bridge and voice to the first one.
When a launch needs translation, the new window starts its own proxy on an unused loopback port and waits
until it is ready. This also handles launches made while the proxy is starting.

## What's different from the terminal

- **Terminals.** Each session is drawn from an alacritty_terminal screen: crisp text in your font (with its
  ligatures, so Fira Code's `->` and `!=` join up), box drawing that joins between cells, colour emoji, 10,000 lines
  of history under the wheel, and selection by drag, double-click (a word) or triple-click (a line). Selections copy when you let go, as in the
  terminal UI. Programs that ask for the kitty keyboard protocol get it, so shift+enter, ctrl+enter and friends
  reach Claude Code and Codex as themselves.
  Ctrl+Shift+Up/Down scrolls the active session in its terminal or Focus view. Full-screen programs that handle
  the mouse receive a wheel step; ordinary terminal history and Focus move one line. Shift+Up/Down stays
  available to the running program, including Codex's reasoning controls. Wheel notches move two
  terminal rows or one conversation line; touchpads keep their pixel movement, with small movements accumulated
  until the terminal can move a row.
- **Photos, videos and PDFs.** Pictures, videos and PDFs your agents open (`bro open`), send you, make, look at
  or name in a reply show in the media panel beside your sessions instead of another app. That includes what a
  script or an MCP tool writes, Codex's generated pictures and the links in its replies. When the session
  you're in sends one, the panel switches to it. Zoom pictures with the wheel,
  drag to pan, play, scrub, loop and unmute videos, then copy it (a still picture as the picture, to paste into
  a chat, a document or an editor; a video, a song, a GIF or a PDF as the file, as Explorer or Finder copies it),
  copy its path (click the path under its name), @mention it into the session, show it in its folder or open it
  in its own app. The gallery shows the session you're in, or all of them.
  Dropped files and alt+v pastes join it too. Programs and scripts are never run from a click.
  A PDF shows its pages, drawn by bro itself the same way on Windows, macOS and Linux: Page Up and Page Down
  (or the arrows on the page while the pointer is over it) turn them, and they zoom and pan like a picture.
  Double-click a recent thumbnail or the preview to fill Bro's window with that media. Its bar across the top
  has **Back** at the far left, well away from the window's own close button; **Esc** or another double-click
  also returns to the panel.
  Right-click a thumbnail or the preview for its menu: everything above, plus play, mute, loop, fit or actual size
  and filling the window, each with its key.
- **HTML as the page.** An HTML file you click or an agent opens previews as the page itself, styles, scripts,
  pictures and all, in the system's web view (WebView2 on Windows, WebKit on macOS). The scroll keys scroll it,
  `m` swaps to the source and back, `o` opens it in your browser. Click into the page to use it; **Esc** still
  closes. Web links open in your browser. Linux shows the source.
- **The mouse everywhere.** Every row, tab, button and option the terminal UI has is clickable, with hover states;
  drag the sidebar's edge, split dividers and tile edges; scroll anything with the wheel.
- **Session tabs on top, what they list on the left.** Pick a project (or the **Orchestrators**, while one runs)
  in the sidebar and the strip over the sessions lists its sessions: the project's icon and name first, then
  **All**, then a tab for each session. Every sidebar row says what its sessions are doing: how many run (a spinner
  while one works), how many wait on you and how many finished while you were away. A session's tab leads with its
  agent's mark (with the orchestrators listed, its project's icon too) and ends in what it's doing; click it to
  show that session on its own. **All** tiles the project's sessions, and a second click goes back to the one you
  were on. **All sessions** (Alt+0) puts sessions waiting for you first. Each row shows the project icon,
  session name, recent activity and status. Type to search by project, session, branch, folder or prompt.
  Tab cycles through **All**, **Needs you**, **Working**, **Done** and **Idle**. The time filter by the title
  (**4h**, **8h**, **24h**, **48h**, **1w**, **All**, or ← and →) keeps the sessions used in that time, as on the
  phone. The last row counts the older ones and shows them all again. In a wide window, select a row to see its
  details beside the list.
  Click **×** on a row or middle-click it to close that session. Delete and Ctrl+W close the selected row.
  Bro asks before stopping active work and keeps your search and filter in place.
  Press Enter, double-click a row or choose **Open session** to open it. The back arrow by the tabs and
  the mouse's back button return you to the row you left. Go to a session outside the list (a key, a question in Needs you) and the tabs
  follow it to its project.
  **Needs you**, at the top of the sidebar, lists every session waiting on you, newest first: the name on its tab,
  what it asks (a command to approve, a file to edit, a question its turn ended on, a plan), its project and since
  when. Click one to go answer it. The session itself is easy to find too: its tab, its header and, among several,
  the edge of its card turn amber. With the [question timer](claude-mod.md) on, the time left before Claude decides
  counts down in all of these, on the row in **All sessions** and over the question in Focus View.
  Not going to answer? Click **×** on the card or on the session's **Needs you** tag, press Alt+Shift+A, or
  middle-click the card. **Dismiss all** clears the list. Dismissing answers nothing: the session goes on waiting,
  marked **Waiting** in grey, and comes back when it asks something new. Bro remembers what you dismissed after a
  restart and clears it on your other screens. [Browser requests](browser-control.md) are an exception. Clicking **×**
  hides that request in this window and leaves the browser open. Projects lists the ones with sessions running; the rest wait folded under **Recent**, the
  last used first, with a peek at their icons. Click Recent to open it (or press ↓ past the last project), and
  again to fold it. **+** beside Projects opens another folder; the search box finds projects by name, folded
  ones too, and questions by what they ask. When there are more tabs than fit, Settings → Appearance → Crowded session tabs
  picks between one row that scrolls and up to three stacked rows.
- **Working with several sessions.** **All sessions** (Alt+0) has three views. **List** is the rows to search.
  **Grid** is the sessions themselves, side by side. **Full width** puts them in one column: click a row to open
  its conversation and reply box or its terminal, while the other rows show recent activity. Each session keeps
  its draft. Bro opens All sessions in the view you last picked, and choosing All sessions again from the grid
  goes to the list. Ctrl+T in the list and Alt+Shift+T anywhere open the grid.
  The time filter applies to all three. In Grid and Full width, a session leaves when it was last used too long
  ago and comes back when it's used again. A working session counts as used now. For an agent it's the last
  message that counts, for a shell its last output. Opening a session counts too, and restarting Bro doesn't.
  Going to an older session brings it into the grid, and the one you're in stays. Bro remembers the time you
  picked.
  A project's grid shows all of its sessions. Its full width switch is the icon at the right of the session
  tabs. Sessions from the same project and agent stay together, with a line between groups.
  When the grid gets crowded, Bro moves panels onto more rows. Scroll over a header, a gap or another
  session to see those rows. The wheel inside your active conversation or terminal still scrolls its history.
  Shift+scroll over any panel or drag the scrollbar on the right to move the whole workspace.
- **Project icons.** Each project wears an icon in the sidebar and on its sessions' tabs. bro finds one by itself: first an
  icon in the nearest `.bro` folder inside the project, then the nearest favicon or app icon (`favicon.svg`,
  `apple-touch-icon.png`, `icon.png`…, in `public/`, `app/`, `assets/` or wherever it is), then the nearest logo,
  and failing those the project's letter on a tile of its colour. Right-click a project to choose another: a
  picture from a file, one of the icons found in the project, its letter, or back to automatic. What you choose
  is kept in the project itself (`.bro/icon.<ext>`, and `.bro/project.json` for the letter), so it stays after you
  close the project and comes along with the repository. Found icons are cached in `~/.bro/project-icons/`, so
  they show at once on the next start. Each one is trimmed to fill its tile: clear margins are cut away, and an
  app icon whose symbol sits small on a plain background is brought in closer. App icons get a faint edge, so a
  dark one keeps its shape on a dark sidebar. Dark logos get a light tile behind them on a dark theme, and white
  ones a dark tile on a light theme.
- **Drawn icons.** A project with no icon of its own gets one drawn instead of its letter, quietly, while
  **Draw missing icons** is on (settings → Appearance; on by default). The login you last launched Claude Code or
  Codex on takes a quick read-only look at the project (its README, its manifest) and draws one symbol for what it
  is. bro draws that symbol in white on a tile in the project's own colour (the colour of its name and its letter,
  deepened so the white reads), so every drawn icon looks like part of one set and changes with your theme. A
  drive or your home folder is too broad to look through, so it gets a drive or a house without asking an agent.
  It runs in the background once the window has settled, one
  project at a time and once per project. It takes 15 to 45 seconds and spends a little of that login's usage.
  It doesn't save a session, and it runs none of your hooks or tool servers. The icon appears as soon as it's
  done. Drawn icons are kept in `~/.bro/project-icons/made/`, not in the project, so the repository stays as it
  was. A found favicon, a picture you choose or the letter you ask for always wins over a drawn icon. Right-click
  a project for **Draw an icon for it** or **Draw a new icon**. A failed draw isn't tried again by itself for
  three days.
- **Icons on the phone.** The phone app shows each project with the icon the window shows: beside its name in the
  chats list, and on bro's projects when you start a session. The bridge reads the icons the window keeps in
  `~/.bro/project-icons/` and never looks in the projects itself. It lists each project's `icon` (a versioned
  `/api/project-icons/<file>` address), `iconTone` (`symbol` for a drawn icon, set on a tile of the project's hue)
  and `hue`, and sends the list again within a few seconds of the
  window keeping a new icon. The phone shows the letter, in the same colour as the window's, straight away. It
  loads the picture only when nothing else is waiting, and gives up after 8 seconds. If the picture is missing,
  slow or broken, the project keeps its letter, and the phone doesn't ask for that picture again for a minute.
  With an older bro the chats list looks as it did before.
- **Voice in the header.** The microphone beside the pictures button opens Settings → Voice. Set your
  push-to-talk key there and hold it in any app to speak to Bro. Right-click the microphone to switch
  push-to-talk, start a browser call, or end active calls.

- **No title bar** (Windows). The sidebar runs to the top; minimise, maximise and close sit at the end of the tab
  row. Drag the window by the sidebar's header or any empty part of that row; Snap Layouts still open over maximise.
- **Themes in full.** A VS Code theme looks like itself: its side bar colour around your sessions, its editor
  colour under them, its cursor. SynthWave '84's neon glows, and so does the neon of outrun, vaporwave, cyber and
  nebula.
- **A see-through window.** Settings → Appearance → **Window**: Acrylic frosts the desktop behind bro (Windows 11),
  Glass leaves it clear. **Window tint** (shown once the window isn't solid) sets how much of the theme
  covers it, the same everywhere: sidebar, tabs and sessions are one sheet of glass, while text, buttons and popups stay solid. The
  New session page is part of that sheet: it covers the sessions under it and lets the desktop through as the rest
  of the window does. The palette has them too (`window acrylic`). On macOS and KDE the desktop behind is blurred.

## Git

Press **Ctrl+Shift+G** or click the branch icon in the sidebar or session header. The panel follows the
session’s launch folder, including when you work in a linked worktree. If the folder has no repository,
choose **Initialize Git**. Drag the panel’s left edge to resize it, or expand it to fill the workspace.

In **Changes**, click a filename to read its diff. Check a file to stage it or clear the check to unstage it.
On Windows, **Stage all** skips paths with reserved names such as `NUL` and stages the rest. The skipped
files stay in **Changes** with a warning. Choose **Copy full message** to see every skipped path.
If you edit a staged file, it appears in both sections. The staged diff shows what will go into the commit.
**Discard changes** restores the working file from the index after you confirm.

Choose **Commit** to review the staged files. Leave the message blank and choose **Commit** again to
generate a draft. Review it, choose **Edit** to make changes, or confirm the commit. The same steps
work for **Commit & push** and **Commit, push & PR**. Type your own message to skip generation.
Use Shift+Enter for a new line. Enter a new branch name to commit there.

Bro uses its subscription proxy and a signed-in ChatGPT or Claude account. It prefers your session’s
provider when available. It sends the target branch, commit instructions, staged file counts, up to 64
paths and up to 12 short patches (6 KiB each). Bro skips patches for binary files, common build outputs
and likely secrets such as `.env` files and private keys. Check your staged changes for sensitive text.
If generation fails or the index changes while you wait, Bro stops before committing.

Bro uses the first nonempty set of rules it finds at the root of the worktree. It checks
`.cursor/rules/git-commit-structure.mdc`, then `.gitmessage`, then a repository-local `commit.template`
that points inside the worktree. Next it checks `.github/git-commit-instructions.md` and
`COMMIT_GUIDELINES.md`, then a **Commit messages** section in `AGENTS.md` or `CONTRIBUTING.md`.
Without custom rules, Bro asks for a short imperative subject and a body only when it adds context.

The arrow beside the action button opens more options, including **Fetch**, **Pull**, **Push**, and
stashes. Fetch updates the ahead and behind counts. Pull only fast-forwards.

**History** shows the latest 100 commits. **Compare** shows what HEAD changed since it split from the branch
you select. Switch between unified and split diffs in the preview toolbar. Shift+scroll moves sideways.

Click the branch name to search local and remote branches, create a branch, or start a worktree.
Opening a worktree brings up the session launcher in that folder. Switching branches in place affects
every session using the same checkout.

For GitHub, install GitHub CLI and sign in with `gh auth login`. **PRs** lists open pull requests.
Click a row to read its diff, use the arrow to open GitHub, or choose **Check out** in a clean checkout.
The Git actions menu also lets you create a pull request or publish a local repository privately.

## Focus mode

`alt+f` (or **focus mode** in the palette) shows every Claude Code and Codex session as its conversation instead
of its terminal, in big, clean type across the whole card. You see what you said, what the agent said, and what
it did in between. Each run of steps is one quiet line ("Read 4 files · Changed 2 files · Ran a command", with the
lines added and removed), led by the skill it used when it used one ("Generate voice · Ran 2 commands"); click it
to see the steps, each with an icon for what it is. Steps read as what they did: a skill by its name, an MCP
server's tool by what it did and to what ("Navigate · figma.com", with the server beside it), and the usual
commands by what they do ("Tested bro-proxy", "Pushed fix/timer-clock", "Committed “fix the timer”") when the agent
didn't describe them itself. The folder the session works in and its git branch head the
conversation. The card's header says what the agent is doing: the step it's running and for how long, or how its
thinking is going ("Thinking", "Still thinking", "Deep in thought · 1m 10s", or Codex's own heading for it), "Needs
you" when it waits on you, "Done" when a turn ends.

A new session, before anything's been said, shows its agent's logo in pixels: Claude's spark or Codex's knot. The
pixels pop in from the middle as the session opens and a shine crosses them. The shine comes round again while the
agent gets ready and whenever the pointer moves onto the logo, and the rest of the time it holds still, so an
empty session doesn't keep the window redrawing. Over a see-through window (Acrylic, Mica, Glass) the pixels are
solid, and the glow under them while they move tints the glass without making it any more or less see-through.

- **Replying.** Type in the box under the conversation and press Enter (shift+Enter for a new line). Your message
  shows at once, marked as sending, until the agent has it. Sent while it works, it's queued and keeps its place
  in the conversation; Claude Code reads a queued message at its next step, and it shows where Claude read it.
  Codex sometimes takes the Enter after a paste for a line break and keeps your message in its box; bro checks
  Codex's box after every message it sends (from here, your phone, the web or `bro ctl`), and when the message is
  still sitting there over a fresh line break, takes the line break back out and presses Enter again, up to three
  times. A brand-new Codex playing its welcome animation reads as ready, not as working.
  Up on an empty box brings back what you sent before. Pastes and dropped files land in the box.
- **Dictation.** Click the reply box microphone or press Ctrl+Shift+D (Command+Shift+D on Mac). Review the transcript in your draft before sending. Pi, omp, and Antigravity show the microphone in the session header. [Voice settings](voice.md#composer-dictation)
- **Pictures.** Paste a picture (ctrl+v or alt+v, a screenshot or a copied file) or drop one on the window: it
  waits in the box as a thumbnail the moment you paste it, and goes with your message where you pasted it, held
  there by a mark you don't see. Delete the text around it and the picture stays (it moves to the end); hover
  its thumbnail for a bigger look, **Open** and **Remove**. A pasted path to a picture becomes the picture.
  Pictures in your messages, and the ones the agent looks at or sends you, show as thumbnails too; click one to
  see it in the media panel.
- **Sounds.** When the agent makes a sound file (a voice line, a song) or sends you one, it plays right there: a
  card under the reply that gives its full path, or the step that wrote or sent it, with a play button, the sound's
  own waveform and how long it runs. Click the waveform to play from that point. One sound plays at a time. The
  phone app shows the same card and streams the sound from this computer.
- **Apps.** When Claude uses a tool that comes with its own screen (an MCP App, such as the workout card from
  JustGains' `generate_workout`), that screen shows in the conversation, under the step, as it would on claude.ai
  or in ChatGPT. It's the app itself, live: it scrolls with the conversation, takes clicks and typing, opens its
  links in your browser, and can call its own tools or send Claude a message for you. It matches bro's light or
  dark theme. Nothing changes on the app's side: bro speaks the MCP Apps protocol (and the Apps SDK's
  `window.openai`), and reads the app's page through the session's [bro mod](claude-mod.md), over Claude Code's
  own connection, so claude.ai connectors and servers that need a login just work. The mod has to be on (Settings
  › bro mod) when the session starts. A page read once is kept in `~/.bro/mcp-apps/` and opens at once after
  that, even when its session has ended. The wheel scrolls the conversation unless the app can scroll itself; Esc
  in an app hands the keys back. bro finds an app from the tool's result, so a server has to name its page there
  (`_meta.ui.resourceUri` or `openai/outputTemplate`). One that names it only in its tool list shows as a step,
  as every app does on Linux. The phone app shows the same card in its conversation: bro serves it the app's page
  (`/api/sessions/{id}/apps/{call}`) and passes what the app asks of its server to the session's mod.
- **Model and thinking.** The box's footer says what the agent runs on and how hard it thinks ("Opus 5.5 ·
  thinking high"). Click either for the list to switch from: the models with what each is for, the thinking
  levels the model has. The switch shows at once. Claude Code takes it there and then (`/model`, `/effort`);
  Codex takes it when its turn ends (`/model <model> --reasoning=<level>`, Codex 0.165 and later; an older Codex
  shows its own menu in the terminal). Sessions through bro's proxy switch the same way: proxy mode and the Claude
  pool keep the agent's own models, a session on your other family's logins (Claude Code on your ChatGPT ones) gets
  theirs, and one on an API provider gets that provider's models; type to search a long list.
- **Commands.** Type `/` for the commands the agent takes: its own, the project's and yours (`.claude/commands`,
  Codex prompts) and, for Claude, its skills, best match first as you type. Up and down choose, Tab completes,
  Enter runs (one that needs more after it waits for that), Esc closes the list. A command goes in key by key,
  so the agent's own command menu takes it. One that opens a screen of its own (`/config`, `/resume`, `/model`
  with nothing after it…) shows that session's terminal while you use it.
- **Links.** Web addresses and file paths in the conversation open as they do in the terminal: a file in the
  preview (a picture in the media panel), at its line when it says one, the rest in your browser. A step about a
  file, and the folder at the top, open the same way.
- **Subagents.** When the agent hands work to subagents (Claude Code's Agent tool, forks and background agents
  included; Codex's spawned agents), each one gets a card where it was started. While it works, the card shows
  what it's doing right now and for how long; once it's done, the first line of what it reported. A quiet line
  marks where the agent heard back ("Map every route registration finished"). Subagents still at work also sit
  in a strip over the reply box, so they stay in sight however far the conversation has moved on. When the
  agent's own turn is over but its subagents work on, the header says so ("2 subagents working"). Click a card, a
  chip in the strip or a "finished" line to open that subagent's own conversation in place of the session's: the
  brief it was given (marked "From Claude"), its steps and words as it goes, its report, and how long it took.
  Subagents it started in turn show as cards there too. **Conversation** at the top, or Esc, goes back to where
  you were; anything you send goes to the session and takes you back to its conversation. Codex sends its
  subagents their tasks encrypted, so a Codex subagent opens on its work rather than its brief, and goes by its
  nickname ("Kepler"). bro reads each subagent's own transcript: Claude Code's from the session's `subagents`
  folder, Codex's from its own rollout.
- **Background tasks.** What Claude Code leaves running in the background sits in the same strip: a command it
  started with `run_in_background` (or one that ran past its timeout, or that you sent to the background), a
  Monitor watching a command's output, a workflow. Each chip says what the task is and how long it's been going;
  a Monitor's says what it saw last. Hover one for the command it runs; click it to read its output in the
  preview. When the turn is over and only background work is left, the header says what's still going ("Start
  the proxy on :8080 · 4m 10s", "2 background tasks running", "1 subagent and 2 tasks working"). A task leaves
  the strip when Claude Code says it finished or failed, when it's stopped, when a Monitor's time runs out, and
  when the session's process ends (background tasks don't outlive it). The session's row in the sidebar keeps
  its working spinner instead of a done check meanwhile; hover the spinner for what's still going.
- **Questions and permissions.** When the agent asks (a permission prompt, a question with options), the choice
  shows above the box with its options as buttons. Click one, press its number, or move with the arrows and press
  Enter, as in the terminal; Esc cancels. What you've written in the box never goes into a choice.
- **Stopping.** Esc with an empty box stops a working agent, as in the terminal.
- **The terminal is still there.** The session keeps running at its card's size. The card's header has a terminal
  button. Pressing `alt+f` on a session that shows its terminal brings its conversation back; on one that shows
  its conversation, it turns focus mode off. Shells, Pi and omp keep their terminals.
- Copy a reply with the button at its corner.

Focus mode is remembered in `~/.bro/v2-gui.json`. The terminal UI doesn't have it.

## Keys only the window has

| Keys | Does |
|---|---|
| `alt+f` | focus mode: agent sessions as their conversation, with a box to reply in (again: the terminals) |
| `alt+m` | show or hide the media panel (when you haven't bound alt+m to something else) |
| `ctrl+shift+↑` / `ctrl+shift+↓` | scroll the active session up or down (one line, or a wheel step for programs handling scrolling) |
| `ctrl+f` (`cmd+f` on Mac) | find text in the active Focus View or terminal, including retained history. Enter for next, Shift+Enter for previous, Esc to close |
| `ctrl+=` / `ctrl+-` / `ctrl+0` | terminal font size bigger, smaller, back to 14 |
| `ctrl+shift+c` (or `ctrl+c` with a selection) | copy the selection |
| `F11` | full screen |
| mouse back / forward | the history of what you looked at (as in the terminal UI) |

With the media panel focused (click it): `←` `→` previous and next, `space` play or pause, `m` mute, `l` loop,
`+` `-` `0` zoom, `c` (or ctrl+c) copy it, `shift+c` copy the path, `@` mention it, `o` open it in its app, `del` take it off the list,
`shift+F10` its menu (arrows, `enter`, `esc` in it), `esc` back to your sessions.

Everything else is the terminal UI's keymap, including your own bindings from `~/.bro/v2.toml`; F1 lists them.

## Settings

Session status indicators use an amber wash for a session that needs you and green for an unread finish.
The header and sidebar use an alert or check icon as well, so colour is not the only signal. The amber stays
until you answer or dismiss the request. Focusing a session marks a finish checked and removes its green; merely
tiling a session beside another does not. New work clears the old event, and a later finish or question
can ask for attention again. Provider limits read as paused, rather than asking for an answer.

Desktop Settings → Sessions → Session status indicators turns the treatment off. Mobile has the same switch
under Chats → More → Settings. The desktop switch applies to its connected clients too; the mobile switch can
hide the treatment just on that phone. Neither switch resets checked events. Mobile foreground chat focus
acknowledges the same event on the desktop, with its identity included so a delayed receipt cannot clear a
newer question or finish.

The bottom of the section list holds your Just Superhuman account: **Sign in** on an ink button while signed out,
your name, credits and **Sign out** after (see [Just Superhuman](using.md#just-superhuman)). A window too short for
it gets one row there, and a window too narrow for the section list gets that row under the page.

The window keeps its size, place, panel widths and font size in `~/.bro/v2-gui.json`. Everything else, from the
theme to the terminal font (Settings → Appearance → Font), is shared with the terminal UI in `~/.bro/v2.toml`, so
both look and behave the same; the window's material (`material`, `material_tint`) lives there too. Custom themes
in `~/.bro/themes/` restyle the window too, live, and can set its side bar (`panel`) and cursor (`cursor`). The
Appearance's **Create a custom theme** opens a floating live editor: two seed colors, advanced color families,
semantic app-area inspection and separate Light/Dark palettes. **Aurora studio demo** opens the bundled example.
The editor can be moved, resized or minimized; Cancel restores the previous theme. The
picker's **Import** accepts T3 Code v1 JSON and VS Code JSON/JSONC palettes; **Export** saves a portable T3 file.
Imported palettes keep separate window, sidebar and terminal colors, including transparency. Browser-only CSS
is kept for export but is not applied to the native window. See [Themes](using.md#themes) for format details.

Text follows your system: on Windows with ClearType on it's smoothed for LCD screens, as other Windows apps are.
Set `BRO_TEXT_AA=grayscale` (or `rgb`, `bgr`) to choose yourself. Over a see-through window text is always
greyscale: colour fringes would show against what's behind.

## When the window won't open

The window draws on the GPU. On Windows bro starts DX12 first, then Vulkan, then OpenGL, each on its own, so a
driver bro doesn't use is never loaded. Elsewhere wgpu picks (Vulkan or OpenGL on Linux, Metal on macOS).

A graphics driver can crash the window as it starts, with no error to catch: Intel's Vulkan driver does over
Remote Desktop. So `bro` stays until the window's first frame is on screen. If the window dies with a crash's
exit code (an access violation, `0xC0000005`, say) while it was starting a graphics API, bro writes that API
down in `~/.bro/v2-gpu.json`, says so on the terminal, and opens the window again without it. Every start from
then on skips it. Started from the Start menu (bro-app) there's no terminal, so a window that still can't open
says why in a message box. Delete `v2-gpu.json` to have every API tried again, after a driver update say.

`WGPU_BACKEND=dx12` (or `vulkan`, `gl`) picks the graphics API yourself and turns the skipping off. `bro-cli`
opens the terminal UI, which needs no GPU at all.

## When the window crashes

On Windows, bro opens its window again if it crashes, usually within a few seconds, and tells you it did. Sessions
in the session server keep running the whole time. After a third crash within ten minutes the window stays closed,
the background bro takes over your sessions, and a message box says so. Closing the window, or ending bro in Task
Manager, doesn't bring it back.

Each crash is listed in `~/.bro/v2-window-crashes.json` with its exit code and how long the window had been open,
and gets a line in `~/.bro/v2-panic.log`. Windows keeps a dump of it in `%LOCALAPPDATA%\CrashDumps`.

## For contributors

How it's built: [gui/ARCHITECTURE.md](gui/ARCHITECTURE.md). The design system: [gui/DESIGN.md](gui/DESIGN.md).
Feature parity with the terminal UI, item by item: [gui/PARITY.md](gui/PARITY.md).

Scripted runs for screenshots and checks (demo mode, safe):

```
BRO_GUI_SCRIPT="wait:2500;key:alt+n;wait:600;shot:F:/tmp/launcher.png;exit" bro gui --gui-child --demo
```

Steps: `wait:<ms>`, `key:<chord>`, `type:<text>`, `paste:<text>`, `drop:<file>`, `alt:down|up`, `move:x,y`, `click:x,y`, `dclick:x,y`,
`rclick:x,y`, `wheel:x,y,lines`, `theme:<name>`, `material:<solid|acrylic|glass>[,<tint %>]`,
`tabs:<scroll|stack>`, `icon:<project>=<picture>` (a picture for a demo project in place of its symbol),
`project:<folder>` (a project in the sidebar with no session in it, for Recent), `shot:<file.png>`, `exit`.
Themes and materials set this way aren't saved. A shot of a see-through window keeps its alpha; what the system
draws behind it isn't in the picture. `python scripts/desk-shot.py shot.png out.png` puts the desktop wallpaper
behind such a shot, frosted as Acrylic frosts it, with the window's corners and shadow.

Every demo project has an icon. Their folders aren't on disk, so each gets a symbol drawn the way bro draws one
for a project with no picture: white line art on a tile in the project's colour (`app/gui/demo_icons.rs`). A real
folder opened in the demo with no picture of its own shows a folder. `BRO_DEMO_UNKEYED=deepseek,zai` leaves those
providers without a key, for the New session page's Other providers. Adding an account in the demo's Profiles opens
no browser and signs nobody in; `BRO_DEMO_SIGN_IN=wait|code|same|failed` picks where it ends (unset: signed in). A
development build outside the demo opens sign-in pages with `BRO_DEV_BROWSER` when that names a program.
