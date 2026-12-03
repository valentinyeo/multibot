---
type: Reference
title: Keyboard shortcuts
description: Full keyboard shortcut list; the Full list is generated from the F1 overlay by node tools/shortcuts-doc.mjs.
tags:
  - shortcuts
  - keyboard
updated: 2026-10-03
---

# Keyboard shortcuts

## Chat & Voice

| Shortcut | Action |
| --- | --- |
| Enter | Send message from the chat composer; queue while busy |
| Shift+Enter | Insert a new line in the chat composer |
| Ctrl+Enter | Force send next queued message immediately (interrupts current turn); with no queue, send the composer draft |

## Multibot chat tools and links

- Click the tool-call chip to reveal or hide a message's tool rows.
- Ctrl+K → Chat: Show / hide tool call details expands or collapses details in the current chat. Ctrl+K still opens the command palette.
- Click a chat link to open it in your default browser. In the terminal pane or a Windows shell session, use Ctrl+click. Only HTTP and HTTPS links open.

## Multibot workspace switcher

| Shortcut | Action |
| --- | --- |
| Alt+Shift+W | Open the Workspaces submenu directly in the command palette |
| Ctrl+K → Workspaces | Open the same submenu, also available by clicking the sidebar workspace header |

The submenu lists All, Frequent, Favorites, and active workspaces. Type to filter, use Up/Down and Enter, or click to switch. Backspace with an empty search returns to the main palette; Esc closes it. There is no sidebar dropdown. Workspace names remain searchable in the main palette, where equally matching sessions appear above workspaces. Sidebar session ordering and Ctrl+Tab cycling are unchanged.

`Alt+Shift+W` is reserved in `crates/multibot-keys/src/lib.rs`. It leaves the browser's `Alt+W` and `Ctrl+Shift+O`, chat's `Alt+O`, and terminal control keys unchanged.

## Multibot browser pane on Windows

| Shortcut | Action |
| --- | --- |
| Alt+A | Open or close the Chrome or Edge pane for the current chat |
| Alt+Q | Switch focus between the pane and chat composer |
| Ctrl+Shift+S | Capture the visible browser tab and attach the PNG to the chat draft |

Each chat remembers the address entered in the pane. Hidden tabs release their browser processes after five minutes and reopen at that address when selected again.

Source of truth for the F1 overlay is `SHORTCUT_ROWS` in `src/shortcuts.zig`. The Full list below is generated from it by `node tools/shortcuts-doc.mjs`. Every new user-facing function ships with a shortcut (when sensible), a Ctrl+K entry, and an F1 row; regenerate the Full list after changing those rows.

- Ctrl+T / Ctrl+K → New Claude session: Create a live chat manually. New Claude processes request Remote Control at startup so the session can appear in the Claude app. Claude versions or accounts that refuse Remote Control keep ordinary chat working. Agents can use the [server command](spawn-multibot-session.md) to create a named chat through account sync instead; no additional Windows binding is needed.
- Ctrl+Shift+Space: Inside multiprompt, start/stop dictation. Escape while recording discards it without changing your draft. Ctrl+K has `Chat View: Toggle Dictation`. From another app, bring multiprompt to the front (global hotkey).
- Ctrl+Shift+S: Screenshot the active browser-pane tab, upload it, and insert its link followed by exactly one space. Works from multiprompt, Chat View, and the focused docked Chrome/Edge pane through the native hook and bridge, independently of Chrome's shortcut binding. Ctrl+K has `Browser: Screenshot → Chat View / Shell`; F1 lists the chord. In Chat View the composer receives focus with the caret after the space, including extension-menu screenshots and Ctrl+V image attachments. An inactive target receives the link without changing tabs or stealing focus; another foreground application and modal editors keep their focus.
- Chrome extension screenshot shortcuts: extension 1.0.62 suggests Ctrl+Shift+S and retains Alt+Shift+S. Both commands and the extension context menu use the same capture/upload/paste transaction. Chrome can leave a conflicting suggested key unbound, and unpacked reloads preserve old bindings: assign it manually at `chrome://extensions/shortcuts` if needed. The app-owned Ctrl+Shift+S path still works while a bound multiprompt pane or the app is foreground; this is not a global shortcut for unrelated Chrome windows.
- + button / Ctrl+V in Chat View: The round + at the left of the composer opens a picker for any file, including png, jpg, jpeg, gif or webp images; Ctrl+V with a picture on the clipboard does the same. Drop files onto the composer or chat, or copy files in Explorer and paste with Ctrl+V. Up to 10 images attach one after another in their original order. Other files (up to 10, at most 200 MB each) are copied over the session's ssh to `~/.multiprompt/uploads/<session>/` on the server, and their server path is inserted at the caret; only server sessions can receive files. Your original files are kept. The image is uploaded to screencast2 (same upload as Ctrl+Shift+S, 10 MB limit) and its link is inserted at the caret with the caret placed after it. Ctrl+K has `Chat View: Attach File`. Image links in any message (https links ending in .png, .jpg, .jpeg, .gif or .webp, or screencast2.com/<id>.png) show as a rounded thumbnail under the text, up to 320 px wide; click one to open it in the browser pane. Thumbnails are cached in `%APPDATA%\ZigShell\imgcache`.
- Ctrl+Shift+D in Chat View: Copy the latest nonempty code block without its fence markers. Ctrl+K has `Chat View: Copy Latest Code Block`; each code panel also has a one-click Copy button that highlights on hover. Keywords, strings, numbers and comments use light/dark-aware colors. This chord is free elsewhere and never consumes Ctrl+Alt/AltGr; existing Ctrl+Shift+C still copies a console selection.
- + / = / - / 0 in the image viewer: Zoom in, zoom out or fit the open image (100% to 400%). The mouse wheel zooms too, double-click switches between fit and 200%, and dragging pans a zoomed image. The - / 100% / + pills sit beside Close; the percentage pill returns to fit. Ctrl+= / Ctrl+- / Ctrl+0 still change the font size. Esc, Close, a click on the dimmed backdrop or switching chats closes the viewer and resets its zoom.
- Ctrl+K `Chat View: Expand table` in Chat View: Open a table full size in a centered card over the dimmed window. It picks the table that fills most of the view, else the nearest one. Each table also shows an Expand button at its top right on hover. The mouse wheel and Up/Down/Page Up/Page Down/Home/End scroll down; Shift+wheel, the tilt wheel and Left/Right scroll sideways. Esc, the X at the top right or a click outside the card closes it and returns to the message box. There is no separate chord: free Ctrl+Shift letters are scarce and the button and Ctrl+K cover it.
- Double click a message: Add a thumbs up to that message, or remove the thumbs up if it is already there. Dragging still selects text.
- Drag in Chat View: Select transcript text with the mouse, or triple-click a message; dragging above or below the viewport auto-scrolls. The selection spans messages and is highlighted behind the characters.
- Click an option card in Chat View: When the latest reply lists two or more options labelled A, B, C or 1, 2, 3, each shows as a card under the reply; a click sends the answer as `A: <option title>` through the normal message queue. When a Claude Code question prompt waits in a local console, its options show as cards, a click sends that option's number, and the Type something else card puts the cursor in the message box. Typing an answer still works. Only the latest reply's cards are clickable.
- Ctrl+C in Chat View: Copy the current transcript selection (CRLF breaks, messages separated by a blank line). Without a selection this is unchanged. Right-click opens Reply and Copy with icons; Copy uses the selection or the clicked message. Tool blocks offer Copy only. Copy link appears on links, and unsent messages also offer Send again and Remove. Copying returns focus to the composer. Ctrl+K also has `Chat View: Copy Selection`.
- Ctrl+A in Chat View: Select all transcript text while the transcript has focus; the composer keeps its own Ctrl+A. Esc clears the selection. Ctrl+K also has `Chat View: Select All Text`.
- Up / Down / Enter in Chat View: With an empty message box, Up focuses the newest message with a highlight ring; Up and Down move between user, agent and waiting messages and the list scrolls to keep the focused one visible. Delete cancels a focused waiting message, including one hosted Claude has received but has not read. Enter starts a Reply; right-click opens the message options (Reply, Copy, reactions), where Up/Down/Enter/Esc choose an action. Esc, typing, pasting, clicking or Down past the newest message returns to the box. Enter in the box with nothing focused still sends. Ctrl+K also has `Chat View: Focus Messages`.
- Live Chat waiting messages: While a message waits for the bot, its bubble is faded. It becomes solid only when that message is acknowledged as read. Sending into steering alone does not mark it read; a send failure stays available for retry. Up in an empty message box or Ctrl+K → `Chat View: Focus Messages` selects messages; Delete or right-click → Cancel message takes back a waiting message, including one hosted Claude has already received. Cancellation completes only after Claude confirms it removed that specific message. Already-read messages, unsupported providers and terminal sessions stay unchanged when recall is refused.
- Chat View message styles: Alt+C automatically shows your messages in right-aligned tinted bubbles and full-width replies with a small Claude/Codex avatar. Recorded times include their timezone; screen-copy history never invents timestamps. There is no extra switch or shortcut.
- Chat View formatting: Alt+C reads the exact Claude or Codex conversation through the existing remote helper, including headings, emphasis, lists, tables, links and inline code. Missing identity, missing files or an older/unavailable helper keep the screen-copy fallback. No new shortcut or palette action is needed; the existing Alt+C and Chat View toggle enable it automatically.
- `/` in Chat View: Suggest Claude or Codex commands and skills. Up/Down selects, Tab or Enter inserts without sending, and Esc closes the list.
- `$` in a Codex Chat View: Suggest Codex skills; press Enter again to send after inserting.
- Ctrl+/ in Chat View: Browse all available commands and skills. Ctrl+K also has `Chat View: Insert Command or Skill...`.
- Alt+Q (Alt+M): Switch between typing and the browser pane. With no pane, restore the chat box or shell; in Chat View, lost focus or transcript focus returns to the chat box. Closes Chat Find before switching.
- Ctrl+K -> `Toggle Computer View`: open or close the Computer View pane. It docks as a right-hand split beside the chat and collapses completely when closed. A closed pane owns no webview, no browser process and no background loop, so it costs 0 MB. The pane has a URL bar that accepts only `http://` and `https://` links (a bare `localhost:6080` gains `http://`), plus Reload, Browser (open the page in your normal browser) and Close. On Windows the page renders in an isolated WebView2 profile under `%APPDATA%\Multibot\webview2`, created only when you connect and destroyed on Close; on Linux the same toolbar and URL state render over a dark preview surface. No chord is reserved for it. One link per row.
- Alt+C: Toggle Chat View on/off for the active terminal tab, current tab only. Off for live chats, which stay in Chat View and have no terminal; their Ctrl+K toggle row is hidden. Works from every focus state — terminal, the chat composer, the transcript, or a focused docked browser pane (exits browser focus first). Esc no longer closes Chat View; it only closes an overlay (Ctrl+K/F1/Inbox) opened on top of it. Also a Ctrl+K entry that toggles the same way. Page Up / Page Down scroll the conversation while the cursor stays in the typing box (once the box has grown past five lines and shows its own scroll bar, they scroll the box instead).
- Chat View: Ctrl+K "Chat View: On Everywhere" or "Chat View: Off Everywhere" switches every unlocked session once. Afterwards, Alt+C and tab switches remember each session independently. "Always Chat View for this session" and "Always shell view for this session" immediately lock the session to that view, survive restart, and are skipped by everywhere actions. "Clear Always view for this session" removes the lock without changing the view. All three session actions are also in the right-click tab palette.
- Ctrl+K → "Chat View: Send Queued Messages Now" / "Chat View: Clear Offline Queue": no dedicated shortcut. When Chat View sends into a stalled ssh/tmux link, or the write/Enter fails, the message is queued per tab (FIFO, max 20) instead of being lost and the composer clears. The queue persists across restart in `%APPDATA%\ZigShell\chat-outbox.json` and flushes one at a time once the link is back and the agent is idle at its `❯` input prompt; background tabs flush when their console is idle and the send route does not need focus. "Send Queued Messages Now" flushes immediately (still waits for the idle prompt); "Clear Offline Queue" drops the active tab's queue and reports how many were dropped. Closing a tab drops its queue. Disconnected `.tmux` tabs also auto-reattach on a 5s/10s/20s/30s backoff while Windows reports internet; plain VPS tabs stay manual (Ctrl+Shift+R) because a fresh plain shell would lose the remote session's live state.
- Ctrl+K → `Chat View: Reset this chat`: also in the right-click tab palette and F1 overview; no dedicated shortcut. Clears every local queued, pending and sent bubble for that tab, deletes its disk chat cache and reloads the transcript from scratch. Keeps your unsent composer text, sends nothing and leaves the terminal/agent session running. Automatic cleanup removes exact normalized copies anywhere in user transcript history even if recorded before the send time; Sent bubbles expire after ten minutes once a successful full transcript load completed after the send. On upgrade, the old version-1 local outbox is discarded (including offline queues); new version-2 queues still persist across restarts.
- Chat View send status: every Enter shows the message immediately at the bottom of the transcript as your own bubble with a small status line — `◷ Sending…` while the terminal write/Enter verify runs, `◷ Waiting for connection` while queued offline, and a red `Not sent · click to retry` if the verify gives up (click the bubble to re-queue it). Once the real message appears in the transcript the echo is replaced by the real bubble. If Claude takes the message out of its input box but queues it (it is still working), the bubble stays as `✓ Sent · queued in Claude · click to send now`; clicking it, or Ctrl+K → "Chat View: Send Claude's Queued Message Now", sends Ctrl+X Ctrl+S so Claude takes it immediately. A server chat has no terminal, so the app asks that chat's agent host to take the queued message the same way; if that Claude build cannot, a notice says so plainly. Unconfirmed sends survive a restart as Not sent. Ctrl+K → "Chat View: Retry Unsent Messages" re-sends this tab's Not-sent messages in order; "Chat View: Discard Unsent Messages" drops them. No dedicated shortcut. Ctrl+K → "Chat View: Edit Queued Messages" presses Claude's Up key so the messages Claude has queued come back into its prompt box, and Chat View shows the same text in its own box. No dedicated shortcut.
- Alt+V: Read the newest assistant reply. Press again later for an older reply. Press twice quickly to stop speech. Works in terminal and Chat View. Voice Mode remains available through Ctrl+K.
- Ctrl+K → "Voice Speed: 1x / 1.25x / 1.4x / 1.5x": how fast Voice Mode talks. Default 1.25x. Takes effect on the next reply, no restart needed.
- Ctrl+K → "Update: Relaunch": no dedicated shortcut. When a session installs a new build over the exe you launched from, a small card "vX is ready" with a Relaunch button appears at the bottom left of the sidebar (above the TODAY'S AI card); the x hides it until the next version. The same action is Ctrl+K "Update: Relaunch to vX" (typing "update" shows "no update ready" when nothing is installed). Relaunch saves your session, closes every workspace window gracefully, stops the old telemetry and bridge, and reopens multiprompt maximized on the new version.
- Alt+R: Read the agent's last reply aloud again, right now. Works whether Voice Mode is on or off, and whether or not Chat View is open. With Voice Mode off, it's a one-shot: nothing else changes afterward. Also a Ctrl+K entry, "Voice: Read Last Reply".
- Alt+[ / Alt+]: Read the previous / next agent reply aloud. Previous stops at the oldest, next stops at the newest; Alt+R resets to the newest. Works with Voice Mode and Chat View on or off. Chat View scrolls to and marks the spoken reply while speaking. Also Ctrl+K entries, "Voice: Read Previous Reply" and "Voice: Read Next Reply".
- Ctrl+V / Ctrl+Shift+V: Paste Windows clipboard into focused shell (works in tmux/SSH)
- Ctrl+Shift+C: Copy current console selection to clipboard (if any)
- Ctrl+Click: Open URL under cursor in default browser (works in cmd/tmux/SSH)
- Ctrl+O: Scan visible shell buffer for URLs, pick one from overlay, open in browser
- Ctrl+Shift+K: Open the multiprompt Ctrl+K command palette from any foreground multiprompt surface, including the focused Chrome/Edge browser pane and Chat View. The browser does not receive this chord; Ctrl+K alone still goes to the website when the browser is focused.
- Ctrl+K → **Account: Sign Out**: clear this device's DPAPI login, attempt server revocation, and immediately lock the full window. Offline sign-out is local only; revoke the device from another signed-in device when back online.
- Ctrl+K → **Account: Devices**: list device names/IDs; Yes revokes the displayed device, No advances, Cancel closes. Revoking this device signs it out.
- Ctrl+K opens with your last 5 sessions: with nothing typed, the palette leads with the 5 sessions you viewed most recently across every workspace, newest first, each with its workspace name. The first row is the session you just left, so Ctrl+K then Enter still hops back. Snoozed workspaces and filed-away (hidden) tabs are left out, and the tab you are on is not listed. Below them a Most used header lists your ten most used commands by use count, then every other command sits under a group header (Sessions, Workspaces and windows, Sidebar and tabs, Look and settings, Debug and repair, Browser, Account and usage, Chat View). Within each part safe commands come before closing or removing ones. Up and Down skip headers. Typing a query shows the ranked list without headers.
- Ctrl+K: Quick switcher — search/switch tabs + spawn new shells by name. Also exposes **"Open sessions in this folder"** (search "folder"/"sessions"/"repo"): when a VPS/tmux tab is focused, bulk-attaches every *other* tmux session on the **same host** whose cwd is under the focused session's folder (prefix match on `#{session_path}`). Requires the VPS list source to emit the path — the inline fallback already sends `-F '#{session_name}|#{session_activity}|#{session_path}'`; for `~/.local/bin/tmux-list.sh` append `|#{session_path}` to its `-F` format (4th field after ram; client parser detects path by leading `/`, ram by all-digits, so it tolerates 2–4 fields). Until a host emits the path, the entry just won't match there.
- Alt+T: New workspace tmux tab in its configured or inferred remote folder. It starts Claude: with no workspace-scoped `commands.json` default the program is `claude`, which runs the app-owned host with a minted session id instead of typing into the pane ([agent host](../architecture/agent-host.md)). A workspace-scoped `alt_t` still wins and starts that program after shell startup, so `codex` or `pi` keep the typed terminal start. The plus at the end of the sidebar list and Ctrl+T outside browser focus use the same path.
- Ctrl+T: New workspace tmux tab outside browser focus, same as Alt+T and the plus at the end of the sidebar list, so it also starts Claude by default. When choosing a folder, search includes project folders without Git, empty ones too, and covers up to 1024 folders on each server; the list shows the first 256 matches, so type part of a name to reach the rest. In a focused docked browser, Ctrl+T and Ctrl+K go to the browser; Ctrl+Shift+K opens the multiprompt palette.
- Ctrl+Shift+1: New CMD tab. Ctrl+K also finds Command Prompt, PowerShell, Bash and Git Bash.
- Ctrl+Shift+2: New TMUX tab
- Ctrl+Shift+3: New VPS Remote host 1 tab
- Ctrl+Shift+4: New VPS Remote host 2 tab
- Ctrl+Shift+5: New PowerShell tab
- Ctrl+Shift+F: Toggle full-width for the active session. Hides the sidebar and fills the content pane; remembered per session across restarts. Also a Ctrl+K entry ("Toggle Full-Width").
- Ctrl+K → Server shells: attach or permanently end live shells on any connected host, including detached shells.
- While an agent works, the send shortcut queues a follow-up. The queued tray offers Send now (interrupt and send), Edit, and Remove; Stop remains a separate button.
- Ctrl+Shift+W on a live shell: show Kill/Cancel confirmation; press again within eight seconds or click Kill to end it. Escape cancels.
- Ctrl+Shift+R: Reconnect/reattach the active SSH/tmux tab (recovers a dropped/black session by respawning ssh + reattaching the tmux session). No-op on cmd/pwsh tabs.
- Ctrl+Shift+E: Archive the active tmux tab (press TWICE within 2.5s — the thread band shows the confirm prompt). Kills the remote tmux session (frees VPS RAM), saves {name, tmux session, host, Claude session id, cwd} to archive.json, closes the tab. Resurrect via Ctrl+K: type the archived name -> '\u21A9 <name>' row recreates the tmux session and relaunches `claude --resume <sid>` (or --continue without a stored id). The Claude session id arrives via the SESSION: hook broadcast (v0.28.247). Also available as Ctrl+K 'Archive Session' and in the right-click tab menu (explicit pick = confirmed, no double-press; v0.28.249)
- Ctrl+Shift+B: Cycle sidebar: open -> collapsed -> hidden (0px focus mode) -> open. Ctrl+K 'Sidebar: Expand/Collapse/Hide' jump to a state directly
- Ctrl+Shift+O: Toggle the docked Edge browser pane for the active tab (v0.28.264 — owner-docked top-level borderless Edge, per session; console reflows left, pane docks right). Also Ctrl+K 'Browser: Open URL...' and 'Browser: Insert Agent Instructions' (pastes the `zsb` usage guide into the shell). Drive the pane from the session via the `zsb` CLI (on each shell's PATH) or browser-cli/Playwriter. NOTE: the Edge extension + native-messaging host load from the `zigshell-browser-pane` repo folder — keep it; deleting it breaks browser CONTROL (the pane still docks). Windows-only; no VPS path yet
- **Browser-focus escape hatches (v0.28.293):** while the docked Edge pane has FOCUS (the Ctrl+Shift+M isolation state where all keys go to Edge natively), a small set of one-press Alt combos still reach ZigShell — Edge ignores the Alt namespace, so claiming them costs no native browser shortcut. **Alt+I** = jump to Inbox (no Ctrl+Shift+M dance first), **Alt+1..9** = switch workspace (1 is Starred; 2-9 are the first eight stored workspaces), **Alt+J / Alt+K** = cycle workspace (the workspace ones are single-window-mode only, mirroring the shell-focused binds). Everything else still passes to Edge (Alt+Left/Right stay browser back/forward). Mnemonic: Ctrl = Edge, Alt = ZigShell. Implemented in the `keyboardHookProc` browser-focus passthrough block; F1 overview lists the three rows
- Alt+S: Favorite or unfavorite this session. Starred tabs show a small yellow dot and keep it after restart, tmux adoption, or moving tabs. Ctrl+K has `Favorite: Toggle` with its current on/off state; right-click a tab for `Favorite` / `Unfavorite`. Alt+Shift+S still reaches the browser extension.
- Alt+P: Keep the active tab awake — exempts its docked browser pane from freezing/hibernation (v0.28.635). Also Ctrl+K "Keep Tab Awake: On/Off" and the right-click tab menu. Sidebar shows a pin glyph on awake tabs and "z" on frozen/hibernated panes. See [pane hibernation](../browser/pane-hibernation.md)
- Ctrl+K → "Power Saver: Auto / Always / Off": when background timers, VPS polling and hidden tabs slow down (Auto = on battery or Energy Saver). Deep idle applies in every mode.
- Ctrl+K → "Token Ladder: Auto / Burn Claude / Burn Codex": picks which AI plan to use up now. Auto lets the Token Ladder decide; the active choice is tagged "current". The usage panel at the bottom of the sidebar shows the result in its top line ("BURN CLAUDE | auto") and lists the plans the ladder watches.
- Ctrl+K → "Token Ladder: Open Dashboard": opens the ladder's usage page in the browser pane.
- Ctrl+K -> "Inbox: Never Show This Session" / "Inbox: Show This Session Again" (also right-click a tab): permanently exclude or restore that tab in the cross-workspace Inbox, its needs-reply counts, and the inbox button badge. The sidebar blue dot, spinner, and ETA remain unchanged. No dedicated shortcut: Alt+I opens Inbox, Alt+E files a tab temporarily, Alt+U marks it unread, and Ctrl+Shift+U toggles unread-only; an additional modifier chord for this infrequent setting would compete with shell/browser shortcuts.
- Sidebar inbox button (in the workspace strip): Click to open the cross-workspace Inbox. The button shows the local needs-reply count across workspaces and is hidden while Inbox is open and returns when it closes. Alt+I opens the Inbox, or jumps back, on the first visible split in your split order; Ctrl+Shift+I toggles the Inbox. The `★ Favorites` split immediately after ALL shows starred sessions from every window, in the same order and row style as ALL. The Frequent split comes first, before All and Favorites. It shows sessions you sent input to in the last 24 hours, plus watch-only sessions you explicitly selected and kept in front for ten focused seconds at least three times in six hours. Switches alone, attention stepping, Inbox step-jumps, automatic focus and old usage history do not qualify. Qualifying input determines order, otherwise the newest look does; newest appears at the bottom. The selected split survives migration.
- Alt+J / Alt+K: Jump to the next / previous Inbox session from Chat View, the terminal, or the docked browser. Outside an Inbox context, cycle workspaces including Starred. The old Ctrl+Shift+J/K aliases are retired.
- Ctrl+Shift+T: Reopen last closed tab
- Ctrl+Shift+U: Toggle the GLOBAL unread-only filter (sidebar + inbox, one state, v0.28.227): sidebar shows only blue-dot tabs + the active tab (an UNREAD ONLY badge shows beside the new tab plus); inbox filters rows/splits as before. Not persisted. Tab cycling and Ctrl+1-9 skip filtered tabs. Jump-to-next-unread lives on via Alt+J/K and the Ctrl+K "Next unread" row / Ctrl+K+Enter
- Ctrl+Shift+Up / Ctrl+Shift+Down: Move active tab up/down (blocked at group boundary). When sidebar auto-sort is on, first materializes the displayed order and switches Tab Order to Manual
- Mouse drag between Pinned / Recents: dropping a session on either section heading, any session in that section, or a section's group header pins/unpins it while preserving Inbox auto-sort
- Ctrl+G: Toggle active tab's group collapsed/expanded (no-op if ungrouped)
- Ctrl+K → "UI Size: Increase/Decrease/Reset": chrome zoom 80..150% in 10% steps (v0.28.246) — scales ALL UI fonts (one type scale; thread band follows the theme) + tab/inbox/palette row heights; persisted as ui_scale; separate from the shell font zoom below by design (shell zoom changes the terminal grid)
- Ctrl+Plus / Ctrl+Minus / Ctrl+0: Console font bigger / smaller / reset (global override, all tabs, persisted; reset returns to the Windows console default; AltGr-safe). Also Ctrl+K "Font Size: Increase/Decrease/Reset". Fonts are PINNED across monitors (v0.28.238) — no DPI scaling, by user decision. While Chat View (Alt+C) is active, these same keys size Chat View's text instead (transcript + composer, code blocks scale with it; range 10..28pt, default 14, persisted separately from the console font)
- Ctrl+Tab / Ctrl+Shift+Tab: Next/previous tab
- Ctrl+1-9: Switch to tab 1-9. Pressing Ctrl shows the numbers 1 to 9 on the first nine session pictures in the sidebar, in the same order Ctrl+1-9 uses; releasing Ctrl, pressing any other key with it, or leaving the window hides them. Ctrl+Alt (AltGr) never shows them.
- Ctrl+Shift+Y (Ctrl+K "Hibernate workspace"): hibernate the current workspace and every chat in it. Until I wake it is first and keeps them hidden until you wake the workspace; 15 minutes, 1 hour, 3 hours, Tomorrow or Next week wake them at that time. Tab toggles Stay hidden (default: new replies keep them hidden) and Wake on reply (a new reply brings that chat and its workspace back). Wake workspace returns everything. Hibernated chats are listed in View: Hibernated. Remote sessions keep running. From All or Starred, this targets the selected session’s workspace; General only takes a timed snooze.
- Ctrl+K "Wake <name>" (or Settings -> Workspaces -> Wake): wake a hibernated workspace, return all its hibernated chats to the Inbox and switch to it. Snooze deadlines are saved atomically with workspace state in Multibot’s own data directory and survive restarts.
- Ctrl+K "Workspace: Bring Back All Sessions": no dedicated shortcut. For the active workspace it reopens, as tabs in that workspace, every tmux session recorded for it (written when the workspace is snoozed, plus its snooze snapshot) that is still running on a VPS and not open as a tab anywhere. Sessions already open are never duplicated.
- Alt+1..9: Switch in-process workspace (single-window mode): 1 is Starred, and 2-9 are the first eight stored workspaces. Held Alt chains — Alt+1, 2, 3 without re-pressing (focus defers until Alt release so the synthetic-Alt trick can't cancel the held key)
- Alt+Left / Alt+Right: Cycle prev/next workspace (hold Alt, tap arrows; auto-repeat works). Both Alt shortcuts exit the inbox first if it's open. EXCEPTION (v0.28.286): while the docked browser pane is FOCUSED, Alt+Left/Right = browser back/forward instead (the Alt+Shift chord from .285 was dropped - too alien); shell focus always keeps workspace cycling
- Alt+J / Alt+K: Cycle next/prev workspace including Starred outside an Inbox context (vim order; hold Alt, tap J/K — same as Alt+arrows)
- Alt+Space: Open the window's system menu (move/size/minimize/maximize/close — e.g. Alt+Space, x = maximize). The menu appears on Alt RELEASE (v0.28.239 — deferred so the foreground claim can't race the held Alt; holding Alt keeps it pending). Hook retargets it to the main window because focus usually sits on the conhost child
- Win+Left/Right/Up/Down: Snap left/right half, maximize, restore/minimize — retargeted to the main window because focus sits on the conhost child. Pressing Left/Right when already snapped to that edge hops to the adjacent monitor's opposite half (native cycle semantics)
- Win+Shift+Left/Right: Move the window to the adjacent monitor, preserving maximized state (v0.28.235 — natively these targeted the conhost child and did nothing)
- Ctrl+K → "Sort Workspaces": drag rows by their ≡ handle (or Ctrl+Up/Down) to reorder the workspace pills; Enter switches to a pill; order persists (registry + session + inbox)
- Ctrl+N: New ZigShell window (single-window mode: new in-process workspace)
- Ctrl+Shift+W: Delete the current session. Ctrl+W is left for the browser pane, where it closes the tab. Close the app from Ctrl+K.
- F1: Open the in-app keyboard-shortcuts overview overlay (Esc/F1/click to close; ↑↓ or j/k to scroll). Also a Ctrl+K entry ("Keyboard Shortcuts"). **When adding/removing a shortcut, update `SHORTCUT_ROWS` in `src/shortcuts.zig` and run `node tools/shortcuts-doc.mjs` to regenerate the Full list.**
- F2: Rename the visible session name. With the sidebar open, edit its tab. With the sidebar collapsed or hidden, edit the top title. In Inbox, edit the selected row.
- Enter saves, Esc cancels, and leaving the name saves.
- Type `/rename <name>` in Chat View to rename the session.
- Right-click tab: Open the Ctrl+K palette in TAB-CONTEXT mode (v0.28.240 — the native menu is gone): Archive Session (tmux tabs, v0.28.249, one-pick = confirmed), Favorite/Unfavorite (Alt+S), Move to Workspace… (links into the wsmove submenu, targets the right-clicked tab), group commands (add to new/existing group, remove, new tab in group), Clear tab selection. Actions target the CLICKED tab (captured by shell_id), not the active one; with a Ctrl+click selection the selection-wide variants show and moves apply to the whole set. Esc closes; Backspace on empty query = back to the normal palette.
- Ctrl+K, right-click tab, or the chat three-dot menu: choose Bot face or Bot color, then a named option or Auto. Bot face also offers Upload image and Reset. Pictures for account-backed remote sessions sync to your phone automatically. Local shell pictures stay on this computer. Reset shows the chosen face and color, and removes the shared picture. Offline picture changes sync after reconnecting.
- No dedicated shortcut — Close all disconnected sessions: use Ctrl+K or right-click a tab. Choose the counted action. Pinned and unpinned disconnected sessions close. Live sessions stay open.
- No dedicated shortcut — Session ETA: when an agent hook reports a time estimate for the in-flight request, the sidebar row shows a countdown ("12m", "1h 20m", amber "+4m" once overdue) and a thin progress line, Chat View's header shows "ETA 12m, done about 14:27", and Inbox rows show the same countdown. No hook wired up yet -> nothing shows. Ctrl+K → "ETA Countdown Numbers: On/Off" and "ETA Progress Line: On/Off" toggle each independently (both default on); Ctrl+K → "Estimate Accuracy" opens a read-only summary of how each agent's estimates compare to actual time taken, computed from `%APPDATA%\ZigShell\eta-log.jsonl`. Esc closes.

## Sync

Opening multiprompt is locked until device login is validated and the initial server layout is fetched. **Sign in** or **Enter** opens the default system browser for Cloudflare Access email one-time-code login. No console, pane or workspace UI is restored before success. No vault password is required by the optional layout service; encrypted-vault foundations are separate future work.

<!-- SHORTCUT_ROWS:START -->

## Full list

### Tabs

| Keys | Action |
| --- | --- |
| Alt+S | Favorite or unfavorite this session |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous tab |
| Ctrl+1 ... 9 | Open session 1-9 in this workspace, pinned first |
| Ctrl+Shift+W | Dissolve the session; stop its agent, keep its history and workspace |
| Ctrl+K -&gt; Dissolve | Stop the agent; keep its history and workspace |
| Ctrl+K -&gt; Quit multi bot | Quit the app; keep server agents and saved chats |
| Ctrl+K -&gt; Copy chat ID | Copy the chosen chat identity |
| Ctrl+Shift+U | Toggle unread-only filter (sidebar + inbox) |
| Alt+U | Mark active session unread / restore blue dot |
| Ctrl+K -&gt; Inbox: Never Show This Session | Toggle permanent Inbox exclusion for this tab (also right-click tab) |
| Alt+J / Alt+K | Next / previous Inbox session, or workspace (including Starred) outside Inbox context |
| Ctrl+Shift+Up / Down | Move active tab up / down |
| Ctrl+G | Collapse / expand tab group |
| Alt+; / Ctrl+; | Use snippets |
| Ctrl+K -&gt; Create Snippet | Save a named paste block |
| Delete twice in snippets | Delete the selected saved snippet |
| F2 | Rename chat title, tab or selected Inbox session |

### Workspaces (single-window)

| Keys | Action |
| --- | --- |
| Alt+Shift+1 | Workspace view: All sessions by recency |
| Alt+Shift+2 | Workspace view: Frequent sessions |
| Alt+Shift+3 | Workspace view: Favorites |
| Alt+1 | Go to Starred workspace |
| Alt+1 ... 9 | Switch workspace: 1 is Starred, 2-9 are stored workspaces |
| Ctrl+K -&gt; Archive workspace | Hide a workspace without deleting its server sessions |
| Ctrl+K -&gt; Archived workspaces | Pick an archived workspace to restore its sessions |
| Ctrl+K -&gt; Delete workspace | Delete a workspace; an empty one goes at once, one with chats asks where they go |
| Right-click workspace pill -&gt; Archive workspace | Archive that workspace; Other stays available |
| Delete in workspace menu | Delete the highlighted workspace from the workspace menu |
| Ctrl+Shift+Y | Hibernate this workspace until woken or a chosen time |
| Ctrl+K -&gt; Wake &lt;name&gt; | Wake a snoozed workspace now and switch to it |
| Ctrl+K -&gt; Workspace: Bring Back All Sessions | Reopen every recorded tmux session of this workspace |
| Alt+Left / Alt+Right | Cycle prev / next workspace |
| Ctrl+N / Alt+N pill | New workspace |

### Inbox (Alt+I)

Inbox has four headline tabs above the same workspace splits. The sidebar lists active work only.

| Shortcut | Action |
| --- | --- |
| Alt+I | Open Inbox |
| Alt+Shift+E / H / D | Open Done / Hibernated / Dissolved |
| Alt+E / Ctrl+Shift+E | Mark Done; in Done, move back to Inbox |
| Alt+Z | Undo last Done |
| Ctrl+K | View: Inbox, View: Done, View: Hibernated, View: Dissolved, Done, Hibernate, Dissolve, Reactivate, Move to Inbox |

Done keeps the agent alive and returns to Inbox on a new assistant reply. Hibernate keeps the agent alive until its wake time, or until you wake it. Wake on reply returns early on a reply; Stay hidden does not. Sending a message or choosing Move to Inbox wakes either state. Opening any hidden chat only reads it and does not put it in the sidebar. Dissolve stops the agent and keeps the full history and workspace. Its Reactivate button, Ctrl+Shift+T, or a new prompt restores that same chat. No timer or reply wakes a dissolved chat.

The Inbox is keyboard-first and minimal. While it is open, the sidebar and the floating header bar (title pill, Inbox and menu buttons) are hidden. Your sidebar preference is untouched and comes back when you leave the Inbox. The provider filter pills (Claude, Antigravity, Codex) and the Unread Only button are not shown; the unread-only filter still works through Ctrl+Shift+U.

The split bar shows only splits that hold at least one session, so no wall of `Frequent 0`, `★ Favorites 0` or `0`-count workspace pills. ALL always stays visible, even with no sessions at all. Tab, Shift+Tab, Left and Right cycle only across the visible splits. A split that empties out drops from the bar and the Inbox falls back to ALL. Empty workspaces still appear in the sidebar workspace switcher and in Settings -> Workspaces.

The search bar stays hidden so the Inbox opens clean. Ctrl+F or / opens and focuses it; Esc closes it, clears the query and restores the full list while the Inbox stays open, and a second Esc closes the Inbox. Closing the Inbox or opening a session resets the search bar for the next visit. Search splits the query into words, and a row matches only when every word appears somewhere in its title, path, last message, workspace, host, agent or session id.

| Keys | Action |
| --- | --- |
| Sidebar inbox button | Click to open; Ctrl+Shift+I toggles; Alt+I opens / selects the first visible split |
| Ctrl+F or / | Open the Inbox search bar; every word must match (so `multi rust` finds `Multi Bot Rust`) |
| j/k or Up/Down or Alt+J/K; gg; Shift+G; 1-9 | Move / top / bottom / jump row |
| Tab / Shift+Tab / Left / Right | Switch workspace split (visible non-empty splits only) |
| e or Alt+E / z or Alt+Z / u | Done (or Move to Inbox in Done) / undo Done / toggle read-unread |
| x / Shift+J/K or Shift+Up/Down | Mark the focused row / mark a range from the anchor (reversing shrinks it); marked rows get a blue border |
| Ctrl+Click / Shift+Click | Mark one row / mark a range without opening it; a plain click clears the marks and opens the row |
| With rows marked | e, Alt+E, Ctrl+Shift+E, h, Alt+H, Ctrl+H, Ctrl+Shift+W, u and Ctrl+K -&gt; Move to workspace act on every marked row, then clear the marks. Ctrl+Shift+W asks for a second press when a live shell is marked. Marks clear on a split or view change and when the Inbox closes |
| Ctrl+K -&gt; Copy chat ID | Copy the chosen chat identity |
| Ctrl+Shift+U | Toggle unread-only filter (global) |
| Alt+I (inside) | Jump back to the first visible split of the Active Inbox |
| q / Esc | Esc closes the search bar first (clearing the query and keeping Inbox open), then clears marked rows, then closes Inbox |

### View

| Keys | Action |
| --- | --- |
| Ctrl+K -&gt; Toggle Computer View | Open or close the Computer View pane beside the chat; closed owns no webview and no process |
| Computer URL bar Enter | Connect or navigate to an http:// or https:// URL; Reload, Browser and Close sit in the same header |
| Alt+C | Toggle the built-in terminal panel: an interactive SSH PTY (`ssh -tt`) on the active session's configured host and `cwd`, or a local login shell when the session is local/offline. Closed means no shell process, no PTY and no polling loop; Clear, Reconnect and Close live in the panel header. Also Ctrl+K -&gt; `Toggle Terminal` |
| Ctrl+Shift+F | Toggle full-width (fullscreen) |
| Ctrl+Shift+B | Cycle sidebar: open / collapsed / hidden |
| multiprompt-browser sidebar | Reveal the sidebar from a shell |
| Ctrl+K Thread Title | [DEV] Subject header above the console (toggle) |
| Ctrl++ / Ctrl+- / Ctrl+0 | Terminal font only (Chat View text size when Chat View is active) |
| Ctrl+K UI Size | App/sidebar only, layered over native monitor DPI |
| Ctrl+Shift+R | Reattach active SSH/tmux tab |
| Ctrl+K -&gt; Reopen server shell | List the detached sessions on this tab's server and attach the one you pick |
| Ctrl+K -&gt; New session in this group | Start a Claude session in the tab's group straight away, in the terminal |
| Ctrl+K -&gt; View: Inbox / Done / Hibernated / Dissolved | Open that lifecycle view with workspace splits |
| Ctrl+F in All Sessions | Reduce the list to matching sessions |
| Space in All Sessions | Mark or unmark the selected unattached session |
| x in All Sessions | Close the marked unattached sessions, or the selected one, after a confirmation |
| Alt+E | Mark Done; keep the agent alive and return on a new reply |
| Alt+Z | Undo the most recent Done |
| Ctrl+K -&gt; Move to Inbox | Restore the selected hidden chat |
| Ctrl+D in Chat View | Start/stop dictation, including while typing in the composer; Ctrl+Shift+D still copies the latest code block; AltGr is untouched |
| Ctrl+Shift+Space / Enter | Start/stop dictation; Enter is stop-only while recording; Escape discards the recording |

### Spawn / Windows

| Keys | Action |
| --- | --- |
| Ctrl+Shift+1 ... 5 | New CMD / TMUX / VPS / PowerShell |
| Ctrl+N | New Multi Bot window |
| Ctrl+Shift+T | Reactivate last dissolved session on its saved history |
| Alt+Space | Window menu (move/size/min/max) |
| Win+Arrows | Snap / maximize / minimize (edge-snapped Left/Right hops monitors) |
| Win+Shift+Left/Right | Move window to the adjacent monitor |

### Palette / Actions

| Keys | Action |
| --- | --- |
| Ctrl+K | Open command palette; it opens with your last 5 sessions |
| Ctrl+Shift+N | Create a Room |
| Ctrl+K -&gt; New room | Create a Room |
| Ctrl+K -&gt; Room name | Open a Room |
| Ctrl+K -&gt; Edit room | Edit the selected Room |
| Ctrl+K -&gt; Account: Sign Out | Forget this device login and lock Multi Bot |
| Ctrl+K -&gt; Account: Devices | List account devices and revoke a device |
| Ctrl+Shift+K | Open command palette from any Multi Bot surface, including browser |
| Ctrl+K → Usage: Sign In to Claude | Force sign-in one telemetry profile in its own terminal |
| Ctrl+K → Power Saver | Cycle when background timers, VPS polling, and idle tabs slow down to save power: Auto, Always, Off |
| Ctrl+Shift+G | Show usage, servers, and app version. Cycle collapsed cards. |
| Ctrl+K -&gt; Usage and servers / collapsed status cards | Show usage, servers, and app version. Cycle collapsed cards. |
| Alt+T | New workspace tmux tab, Claude by default (optional configured program) |
| Ctrl+T | New Claude live chat in this workspace folder (also Alt+T outside the palette and the sidebar plus) |
| Ctrl+K -&gt; New Claude session | Start a Claude live chat in this workspace folder; same as Ctrl+T and the sidebar plus |
| Ctrl+K -&gt; New Codex chat | Start a Codex live chat in this workspace folder, same chat view as Claude |
| Ctrl+K -&gt; New Pi chat | Start a Pi live chat in this workspace folder, same chat view as Claude |
| /login in a Pi chat | Log in to a Pi provider. Pi shows its own prompts and links in the chat, and the next reply uses that login |
| Ctrl+K -&gt; Log in | Log in to a Pi provider from this Pi chat. Same as /login |
| Ctrl+K -&gt; New Cursor chat | Start a Cursor CLI live chat in this workspace folder, same chat view as Claude |
| Ctrl+K -&gt; New Antigravity Sessions | Start an Antigravity CLI live chat in this workspace folder, same chat view as Claude |
| Ctrl+K -&gt; New terminal | Open a plain tmux tab in this workspace folder, no agent |
| Ctrl+K -&gt; Pick repo | Choose the repo this workspace starts new tabs in, when it has no folder yet |
| Ctrl+K -&gt; Set workspace folder | Declare this workspace folder from the repo list; saved for next time |
| Ctrl+K -&gt; Move workspace to server | Point this workspace default folder at the same path on another account server |
| Ctrl+K -&gt; New tab on server | Open one workspace tab on another account server without moving the workspace |
| Ctrl+K -&gt; Dissolve workspace | Stop all live workspace agents after confirmation; keep chats grouped under the workspace in Dissolved. Reactivating a chat restores the workspace. |
| Ctrl+K -&gt; Delete workspace | Remove the workspace folder and move chats to General without stopping agents. |
| Ctrl+K Hibernate | Hibernate the selected chat until a chosen time |
| Alt+H / bare H in Inbox (Ctrl+H fallback) | Hibernate: 15 minutes, 1 hour, 3 hours, Tomorrow 9am, Next week or Until I wake it. Tab toggles Stay hidden (default) / Wake on reply. Type an optional note, then Up/Down and Enter |
| Inbox: Due reminder · Dismiss | Due reminders rise above other chats, including in Unread Only, until dismissed; snoozed workspaces remain quiet until wake |
| Ctrl+V (in Ctrl+K) | Paste into the palette search |
| Browser pane focused | Ctrl+C / Ctrl+V / Ctrl+K pass through to the page |
| Ctrl+K / right-click tab -&gt; Pin to Top | Pins keep sessions above other tabs. Closing unpins them. Archiving and group closing remain protected. |
| Ctrl+K / right-click tab -&gt; Close all disconnected sessions | Close disconnected sessions, including pinned sessions. Keep live sessions. |
| Ctrl / Shift+click tabs, then drag | Select tabs and move them together |
| Drag tab onto a group | Move it there without changing pin state |
| Drag tab: Pinned / Recents | Pinned keeps your drag order; Recents follows the chat you opened or sent to last |
| Click tier heading | Collapse / expand ungrouped Pinned or Recents |
| Right-click group / Ctrl+K | Group: new tab, rename, color, collapse / expand, move workspace, ungroup, close all tabs |
| Right-click tab | Tab actions palette (pin / reattach / mute / close / move / group) |
| Ctrl+K / right-click tab → Bot face / Bot color | Remote faces, colors and pictures sync. |
| Ctrl+K -&gt; Workspace color | Choose a workspace default color or Auto. Manual bot colors stay unchanged. |
| Ctrl+F in Chat View | Chat View: Find in conversation; Enter / F3 next, Shift+Enter / Shift+F3 previous, Esc closes |
| Shift+G twice / End / Ctrl+K "Jump to newest message" | Chat View: jump to the newest message; two Shift+G presses within 500 ms work from the transcript or an empty message box and leave the box empty; also the floating down-arrow button above the message box when scrolled up, with a new-message count when replies arrive; Page Up / Page Down / Home scroll, the thin scrollbar on the right drags, the mouse wheel moves about 3 lines per notch |
| Double-click empty space | Switch between Chat View and the shell (without selecting text) |
| Alt+C | Switch terminal tabs between the shell and the chat view; off for live chats, which have no terminal; also the Ctrl+K row and the tab menu for terminal tabs |
| Ctrl+K -&gt; Switch to chat view / Switch to shell | Show a terminal tab as the chat view or the shell; hidden for live chats; same as Alt+C and the right-click tab menu |
| + button / Ctrl+V in Chat View | Attach files and images: pick, drop, or paste; images become links, other files go to the server session and their path goes in at the caret (Ctrl+K Chat View: Attach File) |
| Right-click Claude message / Ctrl+K reactions | Send a quoted reaction; show its badge |
| Right-click message → Reply / Ctrl+K "Chat View: Reply to latest agent message" | Quote a message. Click × to remove it. Escape cancels quotes when the draft is empty. |
| Ctrl+K "Chat View: Open or fold all tool steps" | Open every tool step's details, or fold them all; click one tool line to toggle it |
| Ctrl+K "Chat View: Toggle todo list" | Show or hide this tab's agent todo list below the title; also click the todo count |
| Ctrl+K "Chat View: Restart the AI" | Chat View: when the AI has stopped in a server chat, restart it and resume the last conversation, then send any held messages; also click "AI stopped" beside the title |
| Ctrl+Shift+D in Chat View | Copy latest code block (also its Copy button or Ctrl+K) |
| Ctrl+K "Chat View: Expand table" | Open the table on screen full size over a dimmed window; also its Expand button on hover. Wheel, Shift+wheel and arrow keys scroll; Esc, the X or a click outside closes |
| Double click a message | Add a thumbs up, or remove it |
| Drag in Chat View | Select text; triple-click a message; drag past the edge to auto-scroll |
| Enter in the selection menu / Ctrl+K "Chat View: Add selection to chat" | Open selection actions. Enter adds text. Esc dismisses. |
| Ctrl+C in Chat View | Copy selected text. Right-click for more actions. |
| Ctrl+A in Chat View | Select all transcript text (transcript focus; composer keeps its own Ctrl+A) |
| Ctrl+K "Chat View: Resync chat" | Chat View: reload messages from the session, repair waiting labels and keep the unsent draft without resending |
| Ctrl+K "Chat View: Fresh start" / right-click tab | Save a handover and start empty context in the same chat; keep its name, picture, address and readable history. Wait for the current reply first |
| Ctrl+K "Chat View: Switch AI to Claude" (Codex, Pi, Antigravity) / right-click tab | Move this chat to another AI and keep its name, picture, place, address and readable history. The new AI starts from a saved handover. Wait for the current reply first |
| Ctrl+K "Chat View: Auto-switch AI when a plan runs out" | When this chat's AI runs out of plan, the host moves the chat to the next AI with plan left, on its own. The name, history and unanswered message follow it, and a row says which AI ran out. Off switches that off, and an AI that ran out is skipped for an hour |
| Ctrl+K "Chat View: Restart this chat on the newest version" | Stop and start this chat's agent on the newest version in the background; it keeps its name and history, and a chat that is mid-reply restarts when the reply ends |
| Ctrl+K "Chat View: Restart every idle live chat" | Restart every running live chat on this server on the newest version; chats that are replying restart when their reply ends. Every live chat also restarts nightly at 04:00 local server time |
| Ctrl+K "Chat View: More Menu" | Chat View: open the round three-dot menu next to the title as one grouped panel: Approve, Stop, Terminal, Rename, History, Done, Hibernate, Dissolve, the current Model, End session and Remove from list; Up/Down/Enter or the mouse choose, Esc or a click outside closes |
| Inbox icon in the chat header | Click the envelope left of the three dots to open the Inbox, same as Alt+I; a blue dot shows while Inbox items wait |
| Up / Down / Enter in Chat View | Up in an empty message box focuses the newest message; Up/Down move between messages including waiting ones, Enter starts a Reply, Delete cancels a waiting message, Esc or typing returns to the box |
| Ctrl+Enter | Force send next queued message immediately (interrupts current turn); with no queue, send the composer draft |
| Enter in Chat View | Send your message; while dictating, stops dictation and sends it with the spoken words |
| Shift+Enter in Chat View | Insert a new line in the chat composer |
| Enter in Chat View with a picker or focused message | Select the highlighted slash command or mention, or reply to the focused message |
| / in Chat View | Suggest Claude or Codex commands and skills; Up/Down, Tab or Enter inserts, Esc closes |
| /plan or /permissions in live chat, or Ctrl+K -&gt; Chat View: Plus Menu | Choose Plan, Ask, Accept edits, or Bypass for this chat; /plan selects Plan first |
| Ctrl+K "Chat View: Plus Menu" | Chat View: open the plus menu left of the message box: Attach file, Model, Effort and, in a Claude chat, Permission level; Up/Down/Enter or the mouse choose, Esc or a click outside closes |
| $ in Chat View (Codex) | Suggest Codex skills |
| Ctrl+/ in Chat View | Browse commands and skills for this session |
| Ctrl+K "Chat View: On Everywhere / Off Everywhere" | Switch every session once; Alt+C and tab switches keep each session independent afterwards |
| Ctrl+K "Chat View: Send Queued Messages Now" | Flush offline-queued Chat View messages for this tab now (waits for the agent prompt) |
| Ctrl+K "Pi Model..." / /model in a Pi chat | Pick any model Pi lists for this chat; the choice applies to the next message, and the chat menu's Model row opens the same list |
| 1 or Alt+Y in Chat View / Ctrl+K "Chat View: Allow" | Approve the pending permission once |
| 2 or Alt+O in Chat View / Ctrl+K "Chat View: Always allow" | Always allow the pending permission this session |
| 3 or Alt+D in Chat View / Ctrl+K "Chat View: Deny" | Decline the pending permission |
| Esc (Chat View, while working) / Stop button / Ctrl+K "Chat View: Stop the agent" | Send Esc to the agent to stop its current run |
| Ctrl+K "Chat View: Reset this chat" / right-click tab | Clear local bubbles and cache; reload history, keep unsent composer text |
| Ctrl+K "Chat View: Discard Unsent Messages" | Drop this tab's Not-sent Chat View messages |
| Ctrl+K "Chat View: Edit Queued Messages" | Presses Claude's Up key so its queued messages come back into the prompt box, where Chat View shows and edits them too |
| Ctrl+X then Ctrl+S in Chat View | Steers: sends the message into Claude now (Claude's Ctrl+X Ctrl+S) |
| Ctrl+K → Token Ladder: Auto | Cycle which AI plan to use up now: Auto, Burn Claude, Burn Codex; Auto lets the ladder decide |
| Ctrl+K → Token Ladder: Open Dashboard | Open the Token Ladder page with every plan's usage and reset clock in the browser pane |
| Alt+V | Read replies. Press later for older. Double-press to stop. |
| Ctrl+K "Voice Speed" | Cycle how fast Voice Mode talks: 1x, 1.25x (default), 1.4x, 1.5x |
| Alt+R | Read the agent's last reply aloud again, right now, even with Voice Mode off |
| Alt+[ / Alt+] | Read previous / next agent reply aloud; Chat View follows the spoken reply |
| Alt+W | Open a URL in a new pane tab and focus the browser |
| Ctrl+K → Sign in to Google in this profile | Open this profile in a plain window without the control channel so Google accepts the sign-in; also offered when Google rejects the sign-in page |
| Alt+A | Toggle the Edge browser pane for this tab |
| Alt+Shift+A | Retry a browser pane that could not connect (Ctrl+K: Retry Browser Pane) |
| Ctrl+Shift+S | Screenshot browser tab, paste link + space, focus Chat View composer or shell |
| Ctrl+Shift+X | Insert current browser tab URL (or most recent) + space at the Chat View caret; never send |
| Ctrl+Shift+L / Ctrl+L | Focus browser address bar |
| Alt+Q | Jump between typing and browser pane; restore typing if no pane |
| Ctrl+K → Browser: Use Browser Address Bar and Tabs / Use App Address Bar | Toggle pane between native browser chrome (tabs+omnibox) and custom URL bar |
| Alt+Left / Alt+Right (browser focus) | Browser back / forward |
| Alt+I (browser focus) | Open Inbox |
| Alt+1..9 (browser focus) | Switch workspace: 1 is Starred, 2-9 are stored workspaces |
| Alt+J / Alt+K (browser focus) | Next / previous Inbox session, or workspace (including Starred) outside Inbox context |
| URL bar ‹ / › | Browser back / forward |
| Ctrl+K or chat menu: Pin this page to this chat | Pin the current page to this chat |
| Ctrl+K or chat menu: Unpin from this chat | Remove this chat's pinned page |
| URL bar pin | Return to this chat's pinned page |
| Ctrl+K → Browser: Auto-Suspend Idle Panes | Toggle idle browser pane suspension |
| Alt+P | Keep this tab's browser pane awake (exempt from freeze/hibernate) |
| Ctrl+K -&gt; External Browser Links When Pane Off | Toggle desktop browser for HTTP(S) links when the session pane is off (default on) |
| Ctrl+K → Close All Browser Panes | Close browser panes in every workspace, keep their saved URLs, and stop any Google Chrome or Microsoft Edge still running on Multiprompt's dedicated browser profile |
| Ctrl+K → Browser: Insert Agent Instructions | Paste the multiprompt-browser guide into the active shell |
| URL bar (click strip above pane) | Type a URL and press Enter to navigate the docked pane |
| Ctrl+Click URL in shell | Open link in the docked browser pane (was: default browser) |
| Ctrl+, / Ctrl+K -&gt; Settings | Open Settings; Escape closes the panel |
| Ctrl+K -&gt; Servers | Add, test and remove the servers Multibot signs in to with its own key |
| Ctrl+K -&gt; Changelog | what changed in each version |
| (agent-reported) Session ETA countdown | Sidebar row shows time left + a progress line; toggle either from Ctrl+K → ETA Countdown Numbers / ETA Progress Line |
| Ctrl+K → Estimate Accuracy | See how each agent's time estimates compare to how long tasks actually took |
| Ctrl+K → Restart Multi Bot | Save session and relaunch the app |
| Ctrl+K → Restart to update | Restart when an update is ready (same as the sidebar card) |
| F1 | This shortcuts overview |

Read chats open at the bottom. Unread chats open at the NEW divider above the first unread message when a previous read position is known; first visits open at the bottom. Sending jumps to the bottom. Replies follow only while near the bottom, so reading older messages is not interrupted.

### Clipboard

| Keys | Action |
| --- | --- |
| Ctrl+V / Ctrl+Shift+V | Paste into the focused shell |
| Ctrl+C / Ctrl+Shift+C | Copy selection / send interrupt |
| Ctrl+Click | Open URL under cursor |

### Chat approvals

| Keys | Action |
| --- | --- |
| Alt+Y | Allow the pending Claude action once |
| Esc | Deny the pending action after closing chat overlays |

<!-- SHORTCUT_ROWS:END -->

### Chat View status and todos

The header shows the completed todo count when available, for example `3 of 7 done`; the model and context left are not shown.
Click the header or use Ctrl+K → `Chat View: Toggle todo list` to expand or collapse the active tab's list.
Completed items use ✓, the current item uses ▸, and pending items use ○.
The list scrolls independently when long; transcript scrolling and selection remain below it.
The toggle stays per tab. No extra keyboard chord is reserved: use the existing Ctrl+K command search.
