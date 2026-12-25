# Bro in a browser

Open Bro on the computer that runs your sessions. On that same computer, the usual address is `http://localhost:10001`. Bro shows the current port if it had to pick another one.

On a second device, use an address you can reach on your private network. The web app needs a direct connection to Bro. Keep the session server off the public internet.

## Sign in with Just Superhuman

1. Sign in to Just Superhuman in Bro on the host computer. In **Settings → Remote Control**, check **Phone and web access**. If you already use **System desktop and commands**, that computer is already on your account.
2. In **Remote Control**, make sure **Phone access** is on so the browser can reach Bro. Open **Pair a phone or browser**. Choose **Copy web link** next to your LAN or Tailscale address. In the terminal interface, select the address and press **W**.
3. Open that link in your browser and choose **Continue with Just Superhuman**.
4. Match the code in Bro with the one on the approval page. Approve **Bro web**, then return to the first tab. If your browser blocked the new tab, use **Open Just Superhuman**.

Bro checks whether your account can open this computer. With **Phone and web access**, only the person who added the computer can sign in. A managed computer follows its [JustConnect permissions](justconnect.md).

The browser stays signed in for up to 24 hours while the bridge runs. Reloading the page keeps the sign-in. Open your name at the bottom of the sidebar and choose **Sign out** to close it. Bro also checks account access every minute. Restarting the bridge, disabling access or losing the account connection ends the session.

On the host itself, local access still opens automatically. To pair another device directly, use the key button next to the network address or press **C**. Open that pairing link directly or choose **Use an access token**. Anyone with a pairing link can control your sessions. Keep it private.

## Work with your sessions

- **All sessions** puts waiting conversations first. **Needs you** narrows the list to sessions that need a decision. When Claude's question has a timer, the time left counts down beside it. The **×** in a session's title dismisses what it asks until it asks something new. Use the filter to find a project or chat.
- Pick a project, then a session tab. **All** tiles the project’s sessions. On a narrow screen, open the menu at the top left to switch sessions.
- Choose **New session** to pick a folder and a profile from the host. A new shell opens in the terminal. Claude Code and Codex also have **Focus**, where you can read the conversation, answer questions, attach files and choose a model.
- **Alt N** starts a session. **Alt B** jumps to the sidebar filter. **Alt 0** lists all sessions. **Alt T** tiles a project. **Ctrl F** or **Command F** searches the active pane.

## From Bro on another computer

The desktop app doesn't need this page. When you [switch to another computer](justconnect.md#switch-to-another-computer), its sessions open in the window you already have. The terminal interface has no window to show them in, so it opens the other computer here, in your browser.

## Build the embedded client

The Rust build embeds the contents of `crates/bro-bridge/web`. The React and TypeScript source lives next to it in `web-client`. Keep both in the same change.

```powershell
Set-Location crates/bro-bridge/web-client
npm ci
npm test
npm run build
Set-Location ../../..
cargo test --locked -p bro-bridge --lib
cargo build --locked --release -p bro-tui --bins
```

Use Node 24 or newer for the TypeScript tests. For development, `npm run dev` proxies requests to the local bridge on port 10001. Set `BRO_WEB_BRIDGE` to another local bridge URL to change that destination.
