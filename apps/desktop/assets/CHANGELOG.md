# Changelog

## 0.1.89

- In **Settings › General › Dictation**, choose **This Mac** to transcribe speech locally or **Remote server** to skip the 2.52 GB model download. Connect over HTTP, HTTPS, or an SSH tunnel (`ssh://host:port`) to a server that accepts `POST /v1/audio/transcriptions`. You can specify a model name, select **Test connection**, and save an API key for each server URL in the system Keychain. Opening a session card at the edge of the screen no longer interrupts a recording in the main window
- Session cards at the edge of the screen now expand when a question or approval needs your attention. When space is tight, the request header scrolls with the conversation so you can read earlier replies above the prompt. Collapse a pending question with one click to read the full conversation, then expand it when you’re ready to answer
- On desktop and iPhone, Japanese labels, menus, setup guides, spoken language names, approval notices, and review actions now use clearer, more natural wording
- On macOS, browsers Chro launches for automation now run under their own app identity, so macOS no longer asks you to let Chro access data from other apps. To enable browser integration for a command-line agent, add the flags to **Arguments** in **Settings › Agents**. Chro no longer adds them by default

## 0.1.88

- On iPhone, the composer, tab bars, and sheets move with the keyboard, even as you swipe down to dismiss it. Compact menus and action sheets open faster and close with a short downward flick, matching the speed of your finger as you lift it. Animations run at up to 120 Hz on supported displays, and you’ll feel a subtle tap when you make a selection
- On iPhone, sent messages glide into the conversation and replies fade in as they stream, without moving earlier messages. If you’ve scrolled up, the button to return to the latest message slides into view while your reading position stays put
- While connected, Chro preloads active, waiting, pinned, and recent conversations on iPhone so you see messages right away when you open or revisit a chat, without a loading spinner. Session rows lift as soon as you touch them. Press and hold to see actions without opening the chat
- In **Settings › Developer** on desktop, large worktree lists now render only the rows in view, and project filters wrap onto new lines. Chro scans and caches disk usage for multiple worktrees in parallel so the list updates right away when you reload it or delete a worktree

## 0.1.87

- Open the archive at the right of **Chats** in the desktop sidebar or in **Sessions** on iPhone without collapsing the section. Search and restore archived chats, including older chats from **General**. On iPhone, project archive buttons line up on the right. On desktop, the Japanese label is now **汎用チャット**, the search hint follows your language setting, and the **Restore** tooltip disappears after you restore a chat
- On iPhone, **Sessions**, **Inbox**, **Automations**, and **Search** now use single-line headers, leaving more room for your lists. **Connecting…** appears beside the title
- When you choose a project on iPhone, **New chat in** and **Done** stay below the status bar as you scroll. **No project** comes first. Tap **Filter projects…** to bring up the keyboard and scroll through matches above it
- On iPhone, use the keyboard’s paste bar or the edit menu to paste links from other apps and multiline text into the composer, text fields, or editor. Focusing a field no longer prompts you to paste, and links no longer turn into temporary file paths. You can’t copy or cut masked text

## 0.1.86

- Your Cloud sessions now share one machine, with a separate sandbox for each session. Open **Cloud** in the header to see which sessions are using it. In **Settings › Cloud & locations**, check agent sign-ins and change the machine size immediately or after all active turns finish
- Your Cloud machine sleeps after 30 minutes of inactivity. Choose **Sleep now** to put it to sleep sooner and keep your sign-ins. Resetting the machine erases its disk but keeps your chats and local worktrees on your Mac
- Open **Work in** on desktop or iPhone to choose **This Mac**, **Cloud**, or an SSH host. On desktop, select **Connect** next to an offline host or hover over a disabled **Cloud** option to see why an agent can only run on your Mac
- If files on your Mac change during a Cloud turn, your iPhone shows that the result is on hold. On your Mac, merge the result, replace your changes, or keep your changes
- Chro now refreshes outdated Cloud sign-in settings automatically when you sign in
- The macOS **Screen Recording** guide now fits in one row. Drag Chro into **System Settings** to grant access. The guide closes cleanly and its shadow no longer gets cut off
- Press `Esc` to close popovers, the focus bar, and overlays at the edge of the screen, one layer at a time

## 0.1.85

- Synced the web client workspace lockfile with plugin rule dependencies, bounded dependency fetches before offline license audits, stabilized first-paint SVG viewport fitting in sandboxed preview frames, and made desktop sleep-hold process tests portable on Windows

## 0.1.84

- Manage policy rules and signed webhook connectors defined in `chro-plugin.toml` in **Settings › Plugins**. Review each plugin directory's SHA-256 fingerprint before trusting it. Editing its files revokes trust until you review the new fingerprint. Store secrets in the system Keychain, test rules against sample commands or external writes with a live trace, and use variable chips in automations triggered by plugin webhooks
- Review commands, MCP calls, and external writes in matching approval cards on desktop. Scroll long arguments within the card, jump to flagged lines, and edit formatted previews before sending changes. Desktop and iPhone show why a policy rule applied. Question cards keep submitting answers separate from stopping the session. Expand the compact pills on completed turns to revisit approvals, rejections, and answers
- Hover over a desktop Markdown table to copy it as Markdown or TSV, or expand it to keep the header and first column in view. You can still select cell text. Switch between tables or key-value cards and raw JSON for MCP results. On iPhone, the project chip and **+ New chat** stay in reach as you scroll the session list, and pending questions open in one sheet
- Inline `svg` diagrams and local `.svg` previews now fit their desktop conversation cards at 100%. Zoom from 25% to 500% with a trackpad pinch, `⌘` or `Ctrl` plus the scroll wheel, or the toolbar. Pan in both directions when zoomed in. At 100%, vertical scrolling moves the conversation. Expand a diagram to explore it without scrolling the conversation behind it
- Open **Localhost preview** in the iPhone dock to browse desktop development servers without setting environment variables. Chro detects listening ports in active project checkouts and worktrees and streams an isolated headless browser over the encrypted mobile link. Tap, scroll, type, send keystrokes, submit forms with cookies, and switch between **Mobile** and **Desktop** (1280px) views
- Fixed an issue where new iPhone sessions could fall back to **Claude Code** while models loaded, even if you chose **Antigravity** or set it as the default. The composer's model sheet now includes a **Runtime** switcher and a **Default** model option. Chro caches model catalogs across launches and updates untouched drafts as soon as you change the default agent in **Settings › Agents**

## 0.1.83

- Add and manage SSH hosts in **Settings › Connections**. Pick a suggested host from `~/.ssh/config` and check the connection as you edit. Choose a host from the composer's location menu to run a session remotely
- Connect **Linear** and **Jira** in **Settings › Connections**. Chro stores credentials in the system Keychain and uses your `gh` sign-in for **GitHub**. Browse assigned issues above the **New chat** composer or attach an issue with `⌘I` or the `@` menu
- Trigger automations from **Slack**, **Linear**, **GitHub**, or **webhooks** signed with HMAC-SHA256. Set up Socket Mode with a Slack app manifest. Chro detects the workspace name automatically
- Generate a `whsec_` signing secret in one click, edit it in a masked field, and copy the webhook path. Deleting an automation removes its dedicated key when no other automation uses it
- Click variable chips to insert values into automation prompts and set time and turn limits for each run. External requests appear as plain text in user messages. Review and approve proposed changes on a card before Chro writes to an external service
- On desktop and iPhone, completed turns now group thinking, tool calls, and progress updates before the answer into one expandable **Worked for** row. Jumping to a search match inside the row opens it automatically
- The session browser in the right dock now follows the latest step and keeps the current action visible. Navigating to another site clears the previous site's screenshot
- Select text within desktop Markdown table cells, including across padding and wrapped lines. Double-click or triple-click to expand the selection, or drag across rows and columns to copy as TSV. Dragging across a link selects text without opening it
- Fixed repeated macOS screen capture prompts after you denied access and left System Settings open. Once you grant access, you can retry immediately without restarting Chro

## 0.1.82

- Local sessions can keep running when you close the window or restart Chro. Check active sessions in the Mac menu bar. Updates wait for running turns to finish before replacing the local runtime
- **Settings › General** now includes **Show in menu bar**, **Launch at login**, and **Prevent sleep while running**. Under **When quitting (⌘Q)**, choose whether Chro asks about active sessions, keeps them running, or stops them all
- Choose where sessions run in **Settings › Connections** and inspect the local runtime in **Settings › Developer**. The new `chro backend` commands are `status`, `drain`, `stop`, `restart`, and `logs`
- File edits in desktop and iPhone conversations now show syntax highlighting, line numbers, a `+`/`−` gutter, and subtle separators between changes. Cards shorten long paths and omit raw `---` and `+++` headers. Highlighting now covers more file types, including `.mjs`, `.cjs`, `.jsx`, `.ts`, `.tsx`, and `.toml`
- Comment on a line or a range in **Split** and **Unified** diffs. Failed GitHub pull request checks and unresolved review threads appear in the right dock and beside the affected lines. Collect them with your comments in **Review drafts**, pick a session, and send the agent feedback with file and line references. Fixed column alignment in Split view
- Opening the session browser in the right dock collapses the inline preview. Chro pauses recording while you sign in manually and folds completed browsing into a compact row of thumbnails
- SVG file previews and expanded diagrams in conversations now fit the viewport at 100%. Pinch or use keyboard shortcuts to zoom from 25% to 500%. Scrolling up past images and diagrams no longer jumps
- Markdown links in conversations now open local `file://` URLs, including paths with `%20` spaces and `#L` line numbers
- On macOS, Chro now checks screen capture permission directly with ScreenCaptureKit. One click on the composer camera or the redesigned floating focus bar starts region selection
- On desktop and iPhone, long options in `AskUserQuestion` cards now wrap across lines and **Recommended** appears as a small monochrome badge
- SSH sessions can discover hosts from `~/.ssh/config`, stream replies live, and reconnect after a dropped connection. Canceling a turn stops its remote process group
- Connect an MCP client to Chro Docs to search and read the public documentation through the hosted endpoint or the standalone `chro-mcp` server

## 0.1.81

- Desktop and iPhone conversations now render agent plan updates as clean cards with normalized completion states, collapse consecutive file reads and searches into a single expandable summary line, show changed line counts beside edited file pills, keep a live step progress indicator above the composer, and retain the final plan card when finished work folds
- Desktop sessions that drive a browser now summarize operations in a single live capture card, keep a browsable step filmstrip in the right dock's **Browser** tab with pause-on-inspect, and hide screenshots while manual login or verification is in progress
- On iPhone, Markdown table cards size columns to fit their contents and scroll horizontally. Copy a table as Markdown or TSV, or expand it to keep the header and first column in view
- The iPhone **Search** tab now offers four scopes (All, Sessions, Needs you, and Files), a project filter, and search history. Results highlight matches in summaries, notes, and branch names. You can also filter sessions at the top of the **Sessions** list
- Desktop conversations now render `svg` code blocks in preview cards and automatically preview `.svg` files when a reply includes their paths
- Click the magnifying glass next to **Projects** in the desktop sidebar to show or hide an inline filter for projects and sessions

## 0.1.80

- Added a camera button beside the microphone in the desktop composer to hide the main window and open a floating focus bar over the app you are looking at
- The focus bar keeps the active model, destination switcher, `/` skills and commands, `@` mentions, voice dictation, and draft intact, and supports attaching multiple screenshots with full-screen guide lines, a crosshair cursor, and live coordinate and size readouts
- Fixed `AskUserQuestion` panels inside Edge session cards so the first line starts cleanly below the header, long questions and options scroll inside a bounded region with a visible scrollbar, and action buttons stay pinned at the bottom
- Fixed a race condition where image uploads queued for a running session could wait until the run finished if the run feed arrived before the start response
- Preserved LF line endings on Windows for `browser-view` desktop document test fixtures

## 0.1.79

- Fixed a macOS crash that could happen when opening a browser tab before the page URL is ready
- URLs on ports blocked by WebKit (such as `4190`) now keep their address and offer **Open in system browser** instead of showing a blank tab
- Files created during a turn become clickable links in conversations automatically once the workspace index refreshes, and inline SVG previews are supported for workspace documents
- The sidebar shows **Continued from** and **Delegated from** links even with Summary turned off, draws delegation branch lines, shows **Recommended** as a badge on question options, and shows time remaining on question and approval cards
- Active `AskUserQuestion` rows no longer show as Interrupted while waiting for your answer
- The next iPhone app adds diff views, the image/video gallery and viewer, Source Control status views, and replying to pending questions directly from notifications, with smoother screen transitions and lower GPU usage during scrolling

## 0.1.78

- Share your Mac screen with a paired iPhone for 15 minutes from Settings → Mobile with **Share screen for 15 min**. The iPhone can view the screen but cannot control it, and **Stop sharing** in the banner or in Settings ends access at once. Sharing is off when Chro restarts
- Delegated sessions now sit under the session that delegated them in the sidebar by default. If you already chose a flat list, Chro keeps your choice
- Chro marks the turns started by a delegation report, so the next iPhone app shows them as events instead of as your messages

## 0.1.76

- Chro checks for updates every hour while it is running. You can see a new release without restarting the app
- Use `chro session delegate --workspace same` to let Codex review uncommitted changes in your checkout. Add `--edit` to hand off editing after your turn ends
- Scheduled automations in an existing session now use the configured model while keeping the session's agent. If the agents differ, Chro reports the mismatch before starting a turn
- In Settings → Mobile, scan the QR code with your iPhone or copy the invitation link. The button no longer opens TestFlight on your computer

## 0.1.75

- The desktop app now supports read-only previews of `SKILL.md` files from a paired iPhone. Opening a skill from a conversation requires an iPhone app update that supports previews

## 0.1.74

- Choose Claude Opus 5.6, Sonnet 5.6, Haiku 5.5 or Fable 5.2 by version in the model picker or CLI. Family names still follow your Claude Code settings. Gemini Auto lets the Gemini CLI choose the model
- Change the model or reasoning effort between turns in an existing session. The session keeps its agent and conversation history
- Answer Codex questions with a choice or free text in the question panel. Browser completion messages no longer show up as control text in replies
- Open Settings → Mobile to install Chro on your iPhone through TestFlight. The installation QR code is separate from the one for pairing
- Move delegated sessions to another parent with `chro session reparent`. The sidebar updates immediately, and future completion reports go to the new parent. Reports now count sessions and turns separately

## 0.1.73

- Chro restarts after an update with your projects and chats in place. Updating to 0.1.72 could restart it on a new, empty profile; this update brings your sidebar back without any action from you

## 0.1.72

- The connection between the desktop and the iPhone app now uses IETF standard encryption (X25519 key agreement, HKDF-SHA256 and ChaCha20-Poly1305). The next iPhone app release needs this desktop version or later. iPhone apps from earlier releases still connect
- The iPhone app links to the privacy policy from the pairing screen and from Settings
- The iPhone app explains why it asks for photo library access when you save an image from the image viewer to Photos
- Questions from Antigravity agents appear in the question panel, and your answers are shown on the question in the conversation
- A project added with `chro project add` or from the iPhone while chro was closed joins the sidebar when a window next opens. A project you removed from the sidebar stays removed
- The pinned prompt above the conversation expands and collapses together with the same prompt in the transcript

## 0.1.71

- File paths written in plain conversation text, such as `src/main.rs:12`, open the file at that line when clicked. Web addresses, timestamps and code calls are left as they are
- The iPhone conversation header lists the session's artifacts: edited files, images and markup. HTML and SVG blocks have a static preview with scripts and external resources blocked, and Source shows the original code
- Mark up an image or a chat photo in the iPhone app and attach it to the current draft as a PNG. The editor's image viewer can share and save images
- Compare image revisions in an iPhone run diff with Before and After or Split
- Preview a development server running on the desktop from the iPhone dock's globe tab. Start the desktop with `CHRO_MOBILE_PREVIEW_PORT` set to the server's port to share it with paired phones

## 0.1.70

- The inbox now holds only sessions waiting for your input and failed runs. Completed sessions stay marked in the session list; turn on Settings › Workspace › Show completed sessions in inbox to keep them in the inbox. The edge toolbar follows the same setting
- New chats are kept in a Chro folder in your Documents folder, where you can find what an agent made. Chats from earlier versions stay where they were
- Web links in a conversation open in a browser tab inside chro. Hold ⌘ (Ctrl on Windows and Linux) while clicking to open a link in your default browser. Email and phone links still open in the system
- A project added with `chro project add`, or from another window, shows in open windows right away, and so does a change to a project's color
- Zooming an image no longer leaves it blank while the sharper version loads, and SVG images stay sharp at high zoom
- Git errors say what actually went wrong, on the desktop and in the iPhone app. A merge with uncommitted changes is no longer reported as a merge conflict, and a merge after the base branch moved ahead asks you to rebase first
- Fixed a new chat or automation sometimes being created in an unrelated project, or in a chats folder left by an older version
- Fixed a new session briefly showing as two spinning rows in the sidebar while its worktree was being prepared
- Fixed an agent's question or approval request not appearing in a session that was already open when the turn started
- Fixed Grok's replies and thinking appearing twice in the conversation
- Fixed a long commit message overflowing the Source Control commit field. The field grows to three lines and then scrolls, and the text no longer runs under the Commit button
- Fixed paired iPhones losing the desktop after the desktop app restarted: the desktop keeps the same port for phones across launches
- The iPhone app has a tab bar with Sessions, Inbox, Automations and Search, with badges for sessions that need you and automations with unread runs
- The iPhone session list matches the desktop's left panel: Pinned, Projects and Chats sections, and a Customize menu for grouping, ordering, row details, filters and Mark all as read. Change a session's icon from its row menu. Inbox pages through sessions that need you, with the conversation, approvals and a reply field. Automations lists scheduled, paused and completed automations: run one now, pause or resume it, or open its session. Each agent has its own icon, and files show icons for their type
- Tapping a text field in the iPhone app opens the keyboard, including the pairing code and the Other answer to an agent's question. A long press on a field shows Cut, Copy, Paste and Select All
- In the iPhone app, the pinned prompt stays visible above a long reply, and the message navigator lists every earlier prompt in the session, loading older messages when you pick one
- In the iPhone app, a long message queue collapses to one line showing the next message, and when expanded it scrolls within a fixed height. Reopening a running session shows its live progress right away
- Fixed the iPhone app crashing when typing into an empty text field, including while entering Japanese, or tapping a field right after its text got shorter

## 0.1.69

- The desktop app is now a native app. It replaces the previous web view based app and installs as an update over it. Installer download names stay the same, and release notes in the app come from this changelog
- Run chro in your browser without the desktop app: `npx @chro-ai/cli` starts a local server and opens chro in your browser, and `chro web` opens a running chro there. The browser signs in with a one-time link, so the long-lived credential never appears in an address
- Brought the latest desktop improvements into the native app: polished conversations and session pickers, agent launch settings and Ask questions, mobile pairing, and cloud sessions under Beta features
- Unified the edge toolbar with the inbox: session icons and compact conversations now match, and tile positions stay with each workspace database. The All sessions list includes projects and chats
- Connected the edge toolbar and region capture to the same on-device dictation as the composer, with shared language and model settings
- Session deletion shows what will be removed while keeping branches, and archived worktrees have a size limit. Fixed pressing Return when saving that limit
- Consolidated Beta features and the English and Japanese settings text
- Restored native Windows window controls, per-machine installation, browser runtime setup and application identity resources
- Fixed update checks showing errors at launch. Restarting for an update waits for pending writes and for the backend to stop
- Fixed delayed handoffs to an already running chro, and kept the desktop API credential out of agent processes
- The iPhone app catches up with the desktop: delete a session and undo an archive from the list, the reworked Settings › Agents with Ask questions, Cloud sign-in and Task references under Beta features, the new base branch, checkout and location pickers for a new session, and in conversations session links, images an agent wrote, nested lists, error details and Retry, plan cards and Allow / Deny cards for commands
- The iPhone app draws Mermaid blocks in replies and Markdown files as diagrams, offline, in light and dark. Tap one to open it full screen and zoom
- When a session's history cannot be loaded, the iPhone app says so and offers Retry. Reopening a session returns to where you left it, and a reconnect no longer clears what was loaded
- Fixed the iPhone app's settings failing to load against chro 0.1.63, which no longer sends the usage analytics setting
- Fixed a long iPhone conversation freezing when scrolled up
- Fixed the delete confirmation counting the project folder as a worktree that would be removed
- Fixed the iPhone session list sometimes showing “Show 1 more” after a session was deleted
- A cloud session has a “Cloud machine” menu above the conversation. It shows whether Claude Code and Codex are signed in on the machine, and signs one in with that agent’s own sign-in page opened in your browser: for Claude Code you paste back the code the page shows, for Codex you enter the code chro shows on the page. One sign-in covers all of your cloud sessions. The menu also opens the machine’s screen, to watch the browser an agent drives
- The first message of a cloud session no longer fails while its machine is still starting: chro waits until the machine answers before sending the repository
- The iPhone app shows “Connecting to <desktop>…” with Retry and Desktops while the paired desktop cannot be reached, instead of a blank screen or “Open a workspace”. Switching to another desktop no longer shows the previous desktop's projects and sessions
- The Source Control commit box starts empty instead of with a timestamp message. A button in the corner of the field writes a commit message from the staged changes with Claude Code or Codex, following the style of the repository's recent commits. Press it again to stop. It only fills an empty field, and a commit the repository refuses, for example because a hook failed, keeps your message so you can fix it and commit again
- Added zoom to the content you are looking at: View › Zoom In, Zoom Out and Actual Size, with ⌘+, ⌘- and ⌘0, and pinch on Mermaid diagrams, images and web pages. The conversation, the terminal, files, expanded diagrams and the built-in browser each zoom on their own, and the sidebar, tab bars and toolbars stay the same size
- An agent's question now takes the place of the composer in a compact panel instead of a large card. Long questions scroll inside it, several questions have back and forward arrows with your position, and a single button reads Skip until you answer, then Continue or Finish
- Added GPT-6.3-Astra, GPT-6.2-Sol and GPT-6.2-Astra for Codex and Grok 4.7, with the new Persistent reasoning effort on models that offer it. The iPhone app's model picker uses the same list as the desktop. Newer Claude model ids such as Opus 5.5 now show by name
- Fixed Codex replies sometimes appearing twice, or the run stopping partway, when the model worked with sub-agents. A newer Codex that sends values chro does not know yet no longer breaks the conversation
- Opening a long session is faster: chro loads the latest turns first and older ones as you scroll up, and a session that delegated a lot of work no longer loads its whole handoff history to show its references
- Fixed chro getting slower the longer it ran: sessions you close are released from memory, and chro stops fetching changes and diffs that nothing on screen shows
- Made text sizes in Settings match the sidebar and conversations, which were larger than the rest of the app
- Fixed audio and video files not playing in the file viewer
- Fixed code views sometimes using a serif font instead of a monospace one
- Fixed inline code drawn out of place when it wrapped onto a new line
- Fixed forking an Antigravity or Gemini session. A fork on these agents now starts a new conversation with a summary of the original instead of failing or adding to the original session
- Fixed a "General" project appearing in the project list after sending in a chat
- Fixed tapping the prompt field in the iPhone app opening another session instead of the keyboard

## 0.1.63

- Added dictation to the composer on Apple silicon Macs: press the microphone beside Send or ⇧⌘D, speak, and press it again to insert the text at the caret. ⌘Return while dictating sends with what you said, and Esc cancels. Speech is read on your Mac by Qwen3-ASR 1.7B, downloaded once (2.52 GB) when you first use it. Settings › General has the model and the spoken language
- The edge toolbar’s talk and the ask field of a region capture now use the same speech recognition as dictation, with punctuation and mixed languages, and still show your words as you speak. Talking no longer asks for the Speech Recognition permission and needs an Apple silicon Mac. The talk language is now the one setting shared with dictation
- Removed usage telemetry: chro no longer sends usage data anywhere, and the Usage Analytics switch is gone from Settings on the desktop and on the phone
- Changed cloud sessions, still a beta, to sign in from Settings › Beta features: turning the switch on starts the browser sign-in, which you can finish from a copied link or cancel, and turning it off signs out. Your account email shows while signed in, and connection problems, cancelled or timed-out sign-ins, and accounts without access each show their own message. A build that carries no cloud service address says that cloud sessions are not available and offers no sign-in
- Restyled the pickers above a new session's prompt: the base branch, worktree or current checkout, and location menus now share one look, with a search field at the top, an icon on each row and the same size and motion as the composer's "+" menu, and the worktree chip shows an icon for the mode in use
- Reworked archiving and deleting sessions in the left panel. Archiving an idle session happens at once and offers Undo; archiving a running one asks first, because it stops the run. Deleting says what goes with it, including the number of uncommitted files, then removes the conversation and the worktrees only that session uses, and keeps the branch. The session leaves the list right away while the deletion finishes, and comes back with a message if it failed
- Reworked the edge toolbar, still a beta: sessions show as icons picked from what each is about, which you can change, and keep their place after you read them. The panel shows a compact conversation, and you can talk to a session or point at the screen and ask it. The toolbar has its own settings for the edge, position, sounds and talk language, and can be turned off from there
- Restyled notices such as "Archived" as one small dark bar
- Fixed Return submitting an answer while an IME conversion was still being confirmed in an agent's multiple-choice question

## 0.1.62

- Fixed the command-line tool and server of 0.1.61, which failed to build for every platform because the Linux build could not link the system keychain library. Sign-in for cloud sessions now keeps its token in the kernel keyring on Linux, which needs no system library, and the macOS Keychain and Windows Credential Manager as before

## 0.1.61

- Updated the model picker: Fable now reads Fable 5.2, which is what the `fable` alias resolves to from Claude Code 2.1.322, and offers the Fast speed toggle like Opus. GPT-6.1 Terra joins the Codex models after GPT-6 Astra, as the Codex catalog orders it, and needs Codex CLI 0.153.0 or newer. On an older Claude Code the `fable` alias still runs Fable 5.1, so run `claude update` to get 5.2
- The `chro` skill now ships working procedures beside its entry file: how to write a delegation brief and review what comes back, how a delegated session finishes and reports, how to cross-check a question with other models, and how to split a session by topic. An agent loads only the procedure that fits. `chro skill install` writes them to `references/` in the skill folder and updates an existing install in place. The command guide still comes from `chro skill show`. The skill now lives in `skills/chro` of the repository, so it can also be installed with `npx skills add n-asuy/chro --skill chro`
- Added cloud sessions as a beta, off by default: turn on "Cloud sessions" under Settings › Beta features, and a new session's location picker offers Cloud beside This computer. A cloud session signs in through your browser, runs its agent in a machine of its own, streams the conversation and approvals back into chro, and brings the result back as a branch you review and merge as usual. The worktree and base-branch choices for a new session moved into the "…" menu next to the picker
- Reworked Settings › Agents: installed agents and agents chro could not find are listed separately, with a count, a Set default button, and links to each agent's docs or install guide. Launch settings are behind "Show launch settings". Claude gains an "Ask questions" switch: when on, Claude can confirm with multiple-choice questions and the run waits for your answer
- Added an edge toolbar as a beta, under Settings › Beta features: a small toolbar at the screen edge for your sessions, shown while chro is in the background

## 0.1.59

- macOS builds are now signed and notarized by Curino LLC, matching the Windows builds. The first launch after updating may ask again for permissions you had already granted to chro, such as controlling other apps
- Fixed the Intel Mac app and the Intel Mac CLI missing from 0.1.58: their build machine type was retired, so they are now built on the same machine type as the Apple silicon builds

## 0.1.58

- Changed the operator API's send-message request: the `queue` true/false field is replaced by `when_busy`, which takes `queue`, `refuse` or `interrupt`. A script that still sends `"queue": false` now has its message queued instead of refused. `chro session send --no-queue` works as before
- Windows builds are now signed through Azure Artifact Signing, and the publisher shown by Windows changes to Curino LLC. Every binary in the installer still carries a timestamped signature, and a release still refuses to publish when signing is not configured
- Added `chro session send --now`, which stops the session's running turn and runs the message next, ahead of anything already queued. It cannot be combined with `--no-queue`
- Added an option to nest delegated sessions under the session that delegated them in the left panel, turned on in Settings with "Nest delegated sessions". A delegating session shows how many sessions sit under it and folds them away with a click, a folded row shows when one of them needs your input, and under the Recent sort a group moves up with its most recently active session
- Added session links in conversations: a session id an agent writes, such as `20CFfEXi`, shows as that session's title with its agent icon, previews the session on hover, and opens it on click
- Added Back and Forward buttons to the title bar, next to the window controls. They do the same as ⌘[ and ⌘] and are disabled when there is nowhere to go
- Changed a long prompt pinned at the top of the conversation to collapse to two lines, so its reply keeps the reading space. Click it to expand
- Changed editing a queued message to save with ⌘Return or Ctrl+Return. Return now adds a new line, and confirming an IME conversion no longer saves the edit by accident
- Fixed the server using tens of gigabytes of memory and slowing down when a command printed a lot of output. Each command in a conversation now keeps the last 64 KB of its output, marked "[chro] earlier output truncated" (the full output stays in the run log), and fast-changing output is sent to the app in batches
- Fixed dev servers, browsers and watchers started by agents running forever after their session was done. Every five minutes chro stops the ones whose session was deleted, was cancelled, had its workspace cleaned up, or has had no run for 30 minutes
- Fixed a session's delegation, note and cleaned-up-workspace notice disappearing from the left panel while a follow-up message was being sent

## 0.1.57

- Fixed raw "Unrecognized JSON message: {...}" lines appearing in Claude conversations when the Claude Code CLI sends a status message chro does not know, such as `command_lifecycle`. These messages are now logged instead of shown

## 0.1.56

- Added a connector line in the left panel that joins the focused session to the sessions it relates to (the ones listed in its Refs), so a delegation or reference group reads as one wherever its rows sit in the list
- Fixed the sidebar spinner staying on after a run ended when a session from another project had been sent just before
- Fixed long runs losing the end of their conversation once the run log hit its size limit: screenshots the agent reads are no longer stored in the log, the limit is raised, and the last part of the budget is kept for the final answer

## 0.1.55

- Changed the `chro` command from `chro task …` to `chro session …`, and the `task` subcommands are gone. Sessions are started, delegated, sent to, waited on (`session wait --for idle|input|settled`), read, noted, forked, merged and rebased through the server's operator API, approvals are answered with `chro approval`, and `chro schema` prints every command, flag and error code as JSON. The commands work against a running `chro-server` without the desktop app open. `chro skill install` installs the skill that teaches Claude Code and Codex these commands, and onboarding and the title-bar agent menu now offer to install or update it
- Added a message queue to the composer: a message sent while a turn is running waits in a list above the input, where it can be dragged into a different order, edited, removed, or sent now (which stops the running turn and sends it). Queued messages are stored by the server, so `chro session send` and `chro session unqueue` see the same queue
- Added annotating an HTML preview: turn on Annotate in the file editor, click an element and write what should change. The notes collect in a tray and go to an open session or a new one as a single card naming each element
- Changed the Refs popover and the left panel to show how sessions relate: delegated to, delegated from, continued from, continued in, uses and referenced by, with one row per related session. A session that delegated work shows how many of its delegated sessions are still running
- Changed editing in the file editor to keep unsaved changes: edits survive switching tabs, files in a session's worktree are saved to that worktree, and a tab shows a dot while it has changes not yet written to disk
- Changed Markdown diffs to open as an editable side-by-side view with change markers, and reworked Markdown editing keys (lists, indentation, formatting shortcuts, callouts) to behave like a dedicated Markdown editor
- Changed the left panel's file-tree switch from one global Inbox/Files toggle to a button on each project's heading, placed before +. Long session lists under a project collapse after a few rows with "Show more"
- Added dragging files and folders from the left panel's file tree into the composer to reference them in a session
- Added playing `.wav` and other audio files in the file editor, with seeking
- Added pinch zoom and two-finger scrolling on a Mac trackpad to the image viewer, and fixed a zoomed image losing its top and left edges
- Added a preview popup when hovering an attached image's file name in a conversation
- Updated the model picker: Sonnet 5.5 and Haiku 5.5 replace Sonnet 5 and Haiku 4.5, GPT-5.5 is gone, and the effort picker offers every level each model accepts, including Max and, for the Codex models that support it, Ultra
- Fixed sessions sharing one worktree losing it when one of them expired after three days. A cleaned-up workspace now shows a notice and is restored from its branch when you send the next message, instead of blocking the session
- Fixed sidebar titles not switching to the generated title once a session started, including sessions forked from one whose worktree was gone
- Fixed ⌘W not returning to the tab you were on before
- Fixed opening an archived session from a link showing the session that was already open
- Fixed images an agent wrote into its reply not appearing in the conversation
- Fixed links to files in the editor reading as one run of label and path
- Fixed the same text appearing twice in a pi run's step list
- Fixed the left panel's Files view reporting "Too many files to show" for repositories with large gitignored folders
- Fixed Excalidraw drawings opened from a session failing to show, and made large drawings open faster

## 0.1.53

- Updated the model picker to the current lineups. Opus now reads Opus 5.5, which is what the `opus` alias resolves to today. GPT-6.1 Sol, GPT-6 Sol and GPT-6 Luna join the Codex models, listed in the Codex catalog's order with its current descriptions, and GPT-5.3-Codex-Spark is gone because Codex no longer serves it. The new Codex models need a current Codex CLI (they were verified on 0.160.0 and fail on 0.153.4), so run `codex update` if a run ends on "not supported when using Codex with a ChatGPT account" or "requires a newer version of Codex"
- Added registering the bundled `chro` command in your shell, the way an editor offers its own command-line launcher. The command links to the copy of the CLI inside the app, so it updates with the app instead of drifting from it. Onboarding has a "Use Chro from your terminal" step that registers it on Continue when no administrator prompt is needed, Settings › Agents has a Chro CLI section to install, repair or remove it, and the title-bar CLI menu shows when the command is missing, points at another chro build, or is registered but not on your shell's PATH. On Windows the app's folder is added to your user PATH instead of creating a link
- Added a Files view to the left panel, beside Inbox: each project's main working tree as a folder tree, with spinners on the folders where a session is running. Selecting a folder shows it in the right dock's new Agent section: the `AGENTS.md` or `CLAUDE.md` that applies there (or the one it inherits from a parent folder), the finished sessions that worked in that folder with how each ended, and "New session here", which starts a session with that folder already mentioned. A session belongs to the first folder its first prompt mentions with `@`, or else to the narrowest folder holding everything its first commit touched. Projects start folded and only load their tree once opened, so the panel stays cheap with many projects
- Changed a duplicated session to take its title from the first prompt you send in it, instead of keeping "source (n)" for good. A duplicate renamed by hand, or one that has already run, keeps its title
- Fixed the hidden scratch project behind "New chat" appearing under Projects after opening one of its chats from a link; its chats belong under Chats, and an entry left over from an earlier build is cleared. A project created by "New chat" now shows up in the left panel immediately instead of after the next refresh
- Fixed paths with non-ASCII characters, quotes or spaces being misread when chro works out which files a commit touched, which could put a session in the wrong folder

## 0.1.52

- Changed the installer file names to drop the version: `Chro_aarch64.dmg`, `Chro_x64.dmg` and `Chro_x64-setup.exe` from this release on. A GitHub "latest" download link only works for a fixed file name, so the versioned names meant the website could send people no closer than the release page. Its download buttons now fetch the installer directly, and the same links can be pasted anywhere without going stale
- Added taking a task's title from the agent: once a Claude Code run completes, the task adopts the title the CLI gave the session (it names sessions after their first exchange and revises the name as the conversation grows), so the sidebar stops reading as a list of prompt first lines. A title typed by hand is kept, before or after, and forked tasks keep the "source (n)" title that records where they came from
- Fixed opening an older session leaving the Changes panel loading, or reconnecting, forever when the run had no changes. The diff stream sent nothing at all for an empty diff, which the panel could not tell apart from a stalled connection; it now always announces the initial set, closes cleanly when the run is merged or its worktree is gone, and the panel shows a spinner, "No changes" or the actual error instead of the same empty state for all three
- Added collapsing the Pinned, Projects and Chats bands of the left panel from their headings. The choice survives restarts, the collapsed count shows what is folded away, and a collapsed band is left alone when a session becomes active, so nothing re-expands behind your back
- Added the browser extension bridge to Claude Code runs: with the Claude in Chrome extension installed, an agent can drive that browser (open pages, read them, click, fill forms) from inside a chro task. Without the extension the run proceeds exactly as before

## 0.1.51

- Fixed Codex sessions failing to start against a current Codex CLI, with the run ending on a request error before the agent had said anything. Chro built its `thread/start`, `thread/fork` and `turn/start` requests from a pinned copy of the Codex protocol, which wrote out every field that copy knew about, including the ones chro never sets, as explicit nulls; a CLI that has since retired one of those fields rejects the request for carrying the key at all. Chro now spells out the fields it actually chooses and sends nothing else, and a reasoning level it has not heard of (`max` and `ultra` arrived with GPT-6) is kept as the server reported it instead of failing the response that carries the new session's id
- Added GPT-6 Astra to the Codex model picker, listed first as the Codex catalog orders it, with the descriptions of the GPT-5.6 models refreshed to match. It needs Codex CLI 0.153.0 or newer

## 0.1.50

- Fixed Windows releases failing to build, which left 0.1.49 with no Windows installer at all. The build-time signing added in 0.1.49 pointed Tauri at the signing script by a path relative to the desktop package, but Tauri runs the hook from its own `src-tauri` directory, so the script was never found and the build stopped with only "failed to run pwsh" to show for it. The path is corrected, and the hook now keeps a log that the build prints when signing fails, so the next problem is readable instead of silent. This is the first release whose Windows installer and every binary inside it carry a signature
- Changed GitHub Release notes to come from the matching section of CHANGELOG.md. The tag annotation that used to carry them is discarded when the tag is recreated on the public repository, so every release page had shown only the commit message

## 0.1.49

- Changed the composer back to Cmd/Ctrl+Return to send, with a bare Return inserting a newline, reversing the send-on-Return switch made in the previous release. The composer holds multi-line prompts, so Return has to stay a newline the way every other multi-line field in the app treats it; both modifiers are accepted rather than branching on the platform, and the Return that confirms an IME conversion still never sends
- Added selecting several entries at once in the Files tree: Shift extends the selection to a range, Alt/Option toggles individual entries, and Cmd/Ctrl stays reserved for opening a file elsewhere. Right-clicking inside a selection acts on all of it, deleting asks once for the whole set, and Rename and Duplicate appear only when a single entry is selected
- Added moving files and folders: "Move to…" opens a searchable list of every folder in the project, including its root and never a destination inside the selection itself, and dragging a selection onto a folder moves all of it. A folder hovered during a drag opens after a moment, so a nested destination can be reached without dropping first
- Added opening the files an agent mentions: a path written in a reply, in a code span, or as a tool call's summary line becomes a link only when it resolves to something that exists (checked for a whole message in one request, against the run's worktree and its project), and clicking it opens that file as a tab, at the referenced line where one is given. Bare web addresses become links that open in the system browser, decided by the address's last label so that `README.md` and `main.rs` stay plain text. Single line breaks in agent replies now render as line breaks instead of being joined into one paragraph
- Added reading a session's earlier turns from the sidebar: the hover preview now carries a rail listing the task's turns, and pointing at one shows that turn's prompt and reply, so a past exchange can be read without opening the session
- Fixed the composer keeping its Stop button after a run had already finished, until the app was reloaded. The database change stream read each touched row back on a second connection while the writing transaction was still open, so it could publish a finished run's earlier `running` state as the last word ever sent about it. Changes are now collected per transaction and published after it commits, in commit order
- Fixed a conversation opening with its prompts visible but every reply missing, and history that failed to arrive being recorded as genuinely empty. A replay now announces itself as soon as the stream opens and ends with an explicit completion marker, so a slow replay is no longer mistaken for a dead one; an interrupted replay retries on its own and then offers "Couldn't load conversation history" with a Retry, instead of standing in for the run's real history
- Fixed a session that continues an earlier one starting a second branch and stranding everything the earlier sessions had committed: a later session now works on the branch its task already has
- Fixed a session whose worktree had lost its `.git` (what an interrupted cleanup leaves behind) failing every diff, commit and rebase with "could not find repository". Such a checkout is now rebuilt from the run's own branch instead of being resumed in place, and a worktree git could not fully delete is pruned so its branch can be checked out again rather than staying reserved forever
- Added refusing a rebase whose only effect would be to discard where a session started: a session continuing an earlier one that has no commits of its own now explains that, instead of silently replacing its starting point with the base branch
- Added a color per project: pick one from the sidebar and a dot appears beside the project's name; projects without an explicitly chosen color stay undecorated
- Reworked how file names are resolved and ranked, so the file tree, search, chat wikilinks and editor links all agree on what a file is called and which one a name refers to. Ranking is now by kind of match first (the file's own name, then an alias from its frontmatter, then a parent folder, then the rest of the path; exact before prefix before substring before fuzzy), refined by how early and how tightly the query matches, with ties broken by how recently git touched the file. Matching is case- and NFC-insensitive throughout, so a name stored decomposed by macOS matches the same name typed normally
- Changed which files are listed without their extension: only the formats chro renders as documents (`.md`, `.markdown`, `.excalidraw`, `.cbase`) hide it, so `main.rs` and `main.ts` no longer both appear as `main`
- Fixed a large HTML file losing its preview: the safe mode that strips decorations from very large documents also suppressed the preview and its Preview/Raw toolbar, even though the preview renders in a frame rather than in the editor and costs it nothing. The preview stays available at any size, and the safe-mode notice appears only while the degraded text view is actually on screen
- Fixed the frontmatter panel offering an editor for properties it cannot represent: a nested map, or a list holding structure, is now shown read-only instead of being flattened when the document is saved
- Fixed clicking a session in the sidebar doing nothing when the address bar already pointed at it, which happened as soon as a URL outlived the tab it described: after closing a session's last tab, or from a diff or browser tab, which carry no address of their own
- Replaced the Developer feature-flag list with a Beta features section in Settings. It lists only features actually offered to this installation, and only those with user-facing copy, so work still being built stays invisible; each one can be turned off on this machine
- Changed Windows releases to sign every binary in the bundle at build time rather than only the finished installer, so the installed app clears Smart App Control when it launches and not just while it installs
- Added `chro cloud` for running chro on a machine managed by a control plane: `login`, `up`, `down`, `status` and `destroy` create, reach, pause and remove the instance that the ordinary `chro task` commands then talk to. Which control plane is entirely the operator's choice. Health and quiesce are answered by a separate small process, so a wedged server can still be inspected and stopped safely
- Changed usage analytics to upload only the events on an explicit allowlist, so instrumentation added anywhere in the app stays local unless it is deliberately listed (file paths were already reduced to their extension before leaving the machine). Development builds record the full local activity stream to a file on disk, which is never uploaded
- Added Claude Fable 5.1 to the model picker, replacing Fable 5. It needs Claude Code 2.1.251 or newer: an older CLI refuses the model with an error that says so and tells you to run `claude update`

## 0.1.48

- Changed the composer to send on Return: Shift+Return and Alt+Return insert a newline, and Cmd/Ctrl+Return still sends, instead of Return always inserting a newline and only Cmd/Ctrl+Return sending. The Return that confirms an IME conversion is left to the IME and no longer sends a half-converted prompt
- Fixed a session showing as finished while its agent kept working, which several separate faults could each cause: the periodic maintenance pass marked every run recorded as running as failed, so a live run was declared dead every cycle; a second server started against the same database did the same before it had any idea what the first one was running; an older run finishing cleared the newer run's spinner and Stop button; and the conversation closed its live log connection as soon as the database said the run had ended, so nothing new appeared until the page was reopened. Runs now end only on their own process or log stream, a second server refuses to open a database another one owns, and a finishing run only clears the session it actually owns
- Fixed headless runs finishing early when the agent started a background job and ended its turn to wait for it: the CLI reported the turn as a success and killed the job on exit, so the session looked complete mid-task and resumed from scratch when prodded. Background tasks are now disabled for the runs chro drives, so long commands are awaited in the turn that started them
- Fixed a resumed session opening with a raw `error_during_execution` blob: the CLI replays the notifications of background tasks left by a previous process, and that replay's completion was taken as the answer to the newly submitted prompt, killing the CLI mid-turn. A run now ends on the reply to its own prompt
- Added approving MCP tool calls requested by Codex from inside the conversation: the request appears as a card naming the tool and its server, showing the arguments it would run with and whether it would run outside the sandbox, and answers with Allow, Allow for this session, Always allow, or Deny
- Fixed Merge reporting a repository error on a branch whose work has already reached the base by another route (the state a rebase and pull leaves behind): it now says there is nothing left to merge. Merge and rebase failures in Source Control are also reported as a readable message instead of the button silently stopping, and branch status is refreshed so the buttons reflect the state the failure left behind
- Fixed SVG and MathML content rendering as empty boxes in documents: sanitization dropped their entire element and attribute vocabulary, and the style reset applied to embedded HTML stripped the presentation attributes that give shapes their fill and size. Diagrams and formulas now render, and diagrams scale down to the content column instead of overflowing it
- Changed links inside the HTML preview to act on the app instead of navigating the preview frame: a link to a workspace file opens that file as an editor tab, and a web address opens in the system browser, rather than replacing the preview with another file's raw bytes and leaving no way back but a refresh
- Changed the media gallery of a session worktree to open as a center tab, the same as the project-level gallery, instead of replacing the Files panel with a grid; the panel keeps listing files while the gallery is open

## 0.1.47

- Added approving agent requests from the terminal: `chro approval list` shows what is waiting (optionally for one task), `chro approval show <id>` prints the full request including the tool input and, for an AskUserQuestion prompt, its options, and `chro approval respond <id>` approves, denies with an optional reason, or answers an AskUserQuestion with `--answer "question=option"`, so a delegated or headless session can be unblocked without opening the app
- Reworked full-text search ranking: content matches are now ordered by relevance by default (files whose name matches the query first, then by how many lines matched, newest breaking ties) and can be sorted by modified date, with all sorting done on the server so it orders the whole result set instead of only reshuffling the first 50 hits. The panel now shows total files and match counts and says when results were capped, instead of silently stopping at the first 50 files found in walk order
- Added jumping straight to a file's changes in the diff: clicking a row in the Source Control list now scrolls the open diff to that file and holds it aligned while the remaining diffs stream in and the rows above it finish measuring, instead of leaving you to find it by hand
- Replaced the per-run Environment popover with a compact status pill: it shows the run's worktree branch and the branch it merges back into as "worktree → target", the aggregate additions and deletions from the same source as the Git panel so the numbers always agree, how many commits the target is ahead, and doubles as the entry point to Source Control
- Added a fullscreen preview for HTML documents that fills the app window and exits on Escape, on switching back to raw source, or when the active file changes
- Changed opening a file from the media gallery or a search hit to return focus to where you were when its tab is closed, so reviewing an image or a match and dismissing it leaves you back in the list rather than with nothing focused
- Guarded diff rendering against very large files: a changed file whose combined old and new content exceeds 512 KB is now reported as too large to render inline instead of blocking the panel while it parses

## 0.1.46

- Fixed automatic updates on macOS never being offered: the updater feed the app polls was assembled while packaging, but each architecture builds on its own runner and so never saw the other's artifact, leaving the published feed missing and the endpoint returning a 404. The feed is now built in a separate step after both signed bundles are published, from the artifacts actually released
- Added continuing a session in a new one: any conversation can branch into a fresh session that starts with the original's history and keeps working in the same worktree or a new one, without writing back into the session it came from. The new session states what it continued from, and when the branch point ended on an error (where the transcript cannot be copied) it starts from a summary of the original instead of failing
- Added delegating work between sessions: `chro task delegate "<brief>"` run inside a session starts a child session immediately, with a digest of the delegating session in its boot prompt. When every task a session delegated has finished, their results are handed back in a single packet and the delegating session wakes with it, so a session can fan work out and be resumed by the results rather than polling for them
- Reworked the model selector to be model-first: models from every runtime are listed together and picking one selects its runtime too, instead of choosing a CLI and then a model. Reasoning effort and output speed are shown per model and only when that model supports them, which adds Claude's fast mode on Opus, and a session that has already started says so rather than silently offering a runtime it cannot switch to
- Added an agent usage meter to the CLI status menu, showing how much each agent CLI has consumed in the current rolling window. It is derived entirely from the per-turn token counts the CLIs already write to their own local transcripts (no credentials, no network, nothing that competes with a running task for the account's quota), and re-reads only newly appended bytes on each refresh
- Replaced the app's interval polling of git and workspace state with change notifications: a per-worktree stream now reports file batches and git metadata changes (commits, checkouts, staging, rebases, branch tips moving), and file status, ahead/behind counts, working diffs, and `.cbase` views refresh when something actually changed instead of on a timer, while still recovering with a full refresh if notifications are ever dropped
- Reworked the command palette into a quick switcher that opens on the places worth going: sessions needing attention, recent sessions, and projects, searchable together, replacing the previous flat "sessions or commands" list
- Reworked the Source Control panel so its numbers cannot disagree with the run: the comparison base now always follows the run's own target branch instead of being separately selectable, the row states plainly which branch is compared against which base, and the totals are held back until the target branch is known rather than briefly rendering a count against a guessed base
- Added merge and rebase buttons to the Source Control panel, enabled only when they can actually do something (rebase when the branch is behind, merge when there is work to land) and refreshing ahead/behind immediately on success. A repository left mid-rebase or mid-merge says so instead of offering actions that would fail
- Fixed a run's diff showing the target branch's own commits as the run's work after a rebase: the diff stream froze its comparison base when the stream was created, so rebasing onto a moved target kept diffing against a stale merge-base until the stream happened to reconnect. The base is now re-resolved as the branch moves, recomputation is held while a rebase is in progress, and deleted files are reconciled correctly on a full pass
- Changed the worktree Files panel to stop mixing two unrelated choices in one control: Changed / All files (how much of the tree to list) stays a segmented control, while the media gallery becomes a toggle at the right edge. Opening a session to review a diff no longer lands on the gallery
- Fixed the media gallery holding thousands of images and videos open at once on a media-heavy run, each video pinning a decoder and a range request; only the visible rows are now mounted, and the grid adapts its columns to the panel or tab it is shown in
- Fixed typing becoming progressively slower in large markdown documents: every keystroke re-scanned the whole document for each of the editor's formatting features. Decorations are now refreshed only for what changed
- Added a Feature Flags section to Developer settings that lists every registered flag with its owner, retirement date, and where its rollout is decided, and allows forcing one on or off locally (with a one-click reset) without affecting anyone else
- Improved `.cbase` tables: cells can be edited inline and show the new value immediately while it saves, a table already loaded stays on screen when you switch tabs away and back or when a file changes underneath it instead of flashing a spinner, and refreshes triggered while a cell editor is open are held until the edit finishes so rows cannot move under the cursor
- Fixed `.cbase` views being slow to open in large vaults by caching parsed frontmatter per file and re-reading only files whose modification time changed, instead of re-parsing the entire vault on every query
- Fixed images and embeds not loading in documents opened from outside the current workspace root, by resolving a reference against the space its own document is addressed in rather than guessing per reference
- Fixed agent CLIs installed through npm failing to launch on Windows while working fine in a terminal: those installs are batch shims, which the Windows process API cannot execute directly, so they are now invoked through the command interpreter on both the execution and the sign-in-status paths
- Changed session rows to share one status marker everywhere they appear (sidebar and quick switcher), so an unread completed run, an unread failure, and a session whose worktree has been reclaimed read the same in every list

## 0.1.45

- Rotated the key that signs automatic updates, which every installation from 0.1.44 and earlier will refuse: the matching public key is compiled into each build, so those versions cannot verify this update or any later one and have to be reinstalled once by hand from the releases page. Installs from 0.1.45 onward carry the new key and update automatically as before. The previous key's password had been lost, which left no way to sign an update at all, so replacing it was the only way to keep automatic updates working
- Changed releases to verify before they publish rather than after: a tagged release now runs the export sanitization and third-party provenance checks first and only builds, signs, and publishes if they pass, so a failing check stops the release instead of surfacing once the installers and packages are already out
- Fixed the released source tree missing the `skills` crate and the skills panel, which made it impossible to build from a clean checkout: the rule that keeps the top-level `skills/` directory out of the published tree was not anchored to the repository root, so it also stripped `crates/skills` (a dependency of the server) and `apps/desktop/src/skills`

## 0.1.44

- Fixed the Windows app failing to reach its own server on every request and websocket, surfacing as an opaque "Failed to fetch" on actions such as picking a project folder: the packaged Windows webview serves the app from `http://tauri.localhost` instead of the `tauri://` custom scheme used on macOS and Linux, and that origin was missing from the server's allowlist
- Added file changes to the Codex conversation: patches Codex applies now stream in as a per-file edit card with a unified diff for edits, the full content for new files, and delete/rename markers, instead of being applied invisibly while only the surrounding messages showed
- Fixed Codex tool calls rendering as several stacked cards: a streaming command no longer leaves an ever-growing copy of its card behind for every chunk of output, MCP calls and web searches no longer show one card for the start and another for the result, and a call that Codex reports on both of its event streams now collapses into a single card
- Fixed a Codex approval prompt piling up into three separate entries (the pending prompt, the tool call itself, and a "user feedback" message when denied); the prompt now becomes the tool card and turns into a denied or timed-out result in place
- Fixed two Codex messages streaming at the same time being merged into one bubble, by tracking assistant replies and reasoning per message so interleaved output stays separate
- Fixed reopening a Codex session after a restart losing its entire tool history (commands and their output, MCP calls, web searches), so a restored conversation now matches what was shown live
- Fixed Codex follow-ups failing outright when a newer Codex CLI reported a thread item this version does not know about
- Moved execution logs fully out of the SQLite database into per-run JSONL files: any logs still held in the old table are exported once at first launch (atomically, never overwriting newer files, and rolled back for a retry if anything fails) before the table is dropped, keeping session resume working on pre-upgrade runs and shrinking the database file for anyone with a long log history
- Fixed replacing a session's context references and reordering the task list applying only partially when a write failed midway, by running each as a single transaction
- Added a marker for sessions whose worktree has been reclaimed by housekeeping: the sidebar shows a struck-through bullet with a tooltip, the session itself explains that its workspace is gone, and the composer is disabled rather than letting a follow-up fail in the backend

## 0.1.43

- Fixed the model picker becoming unavailable after a Codex or Pi session started, so completed turns can select a different model for the next follow-up while keeping the session's runtime fixed
- Updated the Codex model picker to the GPT-5.6 family: GPT-5.6 Sol (frontier model tuned for detail and polish on complex coding and research), GPT-5.6 Terra (everyday workhorse for general coding), and GPT-5.6 Luna (fast, efficient model for repeatable work), with GPT-5.5 kept as the previous-generation frontier option and the older GPT-5.4 and GPT-5.4-Mini entries removed
- Added `-v` / `--version` to the `chro` CLI so it prints the version and exits immediately instead of starting the server, wired the same flag into the bundled server binary, and fixed the launcher error to name Chro when a start fails
- Simplified the CLI status menu's source labels to the plain locator (for example `$CLAUDE_BIN`, `~/.local/bin/claude`, or `pi`) instead of wrapping it in `env override (…)` or `PATH (…)` text

## 0.1.42

- Moved the session Media Gallery into the Files panel's worktree view switcher, so a session worktree now toggles directly between Changed, All files, and Gallery while the Environment popover stays focused on execution, branch, rebase, and merge controls
- Added Windows release signing through SSL.com eSigner: tagged desktop releases now refuse to publish unsigned Windows installers, sign the NSIS installer when signing secrets are present, and include a manual "Verify Code Signing" workflow to catch credential problems before a full release build
- Added a Windows PE import-table check to the desktop packager that verifies bundled sidecars do not import the VC++ redistributable CRT, preventing release builds that would fail on clean Windows machines with a missing `VCRUNTIME140.dll`
- Synced desktop, server, CLI, Tauri, and Rust lockfile version metadata after the 0.1.41 release bump, so packaged builds and release artifacts report the same product version
- Documented the inter-session messaging design from first principles, added a session-persistence storage-model note comparing JSONL event logs with Chro's SQLite index, and added a Reveal.js slide deck for the messaging design

## 0.1.41

- Reworked first-run setup into a single full-screen onboarding wizard (Welcome → Agent → Theme → Open project) with a step progress indicator and Continue/Back plus Cmd+Enter/Esc navigation, replacing the old standalone setup dialog and the separate "Open a workspace" empty state so setup and opening your first project are now one guided flow
- Reworked the onboarding agent step to detect installed CLI agents (Claude Code, Codex, pi) and pick a default: a missing agent now shows its install command with a guide link and a Retry instead of a dead end, and the step re-detects automatically when you return to the window after installing in a terminal
- Removed the silent background installs and sign-in from onboarding (no more hidden `npm install -g` that could fail without telling you); agents now prompt for sign-in on first run and re-authenticate only when their token actually expires, and the manual "Reauthenticate" button next to an already signed-in agent in Settings is gone
- Added a theme step to onboarding to pick Light, Dark, or System with an immediate live preview, skippable at any time
- Reworked the left panel into three fixed sections (Pinned, Projects, and Chats), replacing the group-by dropdown; Projects still expand per repository into their sessions, and each section keeps the recent/name sort
- Added pinning for individual sessions and chats: right-click a row to Pin or Unpin, and pinned items lift to a Pinned section at the top (labeled with their originating project or "Chats"), ordered by urgency then most-recently pinned so awaiting-input and failed sessions still surface first
- Gave non-development work a first-class Chats section that lists chats directly in the sidebar, replacing the previous nameless "General" bucket, and turned the project Home header into a searchable switcher that jumps to any open project or back to Chats
- Reworked the file-search pane into a full-text search with a real query grammar: implicit AND between terms, explicit `OR`, `-` to exclude, `()` grouping, `"exact phrases"`, `/regex/`, field operators (`file:`, `path:`, `content:`, `tag:`, and `line:(…)` to require words on the same line), and `match-case:` control, defaulting to smart-case (case-sensitive only when you type an uppercase letter)
- Changed search results so files matched by content expand into collapsible, highlighted line matches while name-only matches stay a single row, with a results sort menu (file name or path, A–Z or Z–A) and a match-case toggle in the box
- Added a search helper that appears when you focus the empty search box: a clickable reference of the available operators, your last 10 recent searches (de-duplicated and remembered across restarts) to re-run or clear, and inline file-name/path autocomplete while typing a `path:` or `file:` operator
- Added an in-app feedback button to the project tab bar that opens a popover to send general feedback, a bug report, or a feature request straight to the maintainers, with a success toast, a retry prompt on failure, and a "Follow on X" link
- Replaced the top-bar update button with an always-visible version chip that opens a Release notes modal listing the app's changelog newest-first with your running version marked "Current"; the update prompt is now a separate button that appears only when an update is actually available (download and install, restart-to-install, or retry), and the modal also carries a "Check for updates" action
- Added a CLI status menu to the title bar showing each coding-agent CLI and chro's own CLI (whether it was found on PATH, the resolved path and source, and the version it reports), plus the latest published chro release, with an amber warning dot and a click-to-copy `npm install -g` command when a newer release is available or a stale binary is shadowing the intended one on PATH
- Added a list/tree toggle to the Source Control panel's changed-file lists, nesting files under their folders with single-child folder chains collapsed into one row, remembered across reloads
- Fixed sessions getting stuck forever on a running spinner when a run's setup was interrupted (navigating away or the app crashing mid-provisioning): session creation now finishes on the server independent of the request, a failed setup step marks the run failed and releases the session, and any leftover half-created sessions are finalized at startup instead of lingering as zombies
- Fixed pressing Stop during the brief window before a run appears silently doing nothing; it now cancels the run as soon as it exists
- Fixed opening a different session while a new one was still being created yanking your view back to the just-created session

## 0.1.40

- Added server-side materialization for referenced sessions: sessions attached from the composer or `--ref-session` now inject a bounded digest into the executor prompt at run start and follow-up time, including the referenced session title, branch, latest status, last user/assistant exchange, and a `chro task logs <task_id>` pointer for the full transcript
- Fixed the bundled `chro task logs` path so task IDs and slugs fall back to the task transcript endpoint when they are not run IDs, making referenced-session escalation links resolve instead of returning a run-log 404
- Added global workspace shortcuts: Cmd/Ctrl+K and Cmd/Ctrl+P open the session-search palette, Cmd/Ctrl+Shift+F opens file search, and Cmd/Ctrl+N starts a new chat
- Moved the session-search palette out of the projects dock so it opens from the same shared modal whether triggered by the sidebar button or a keyboard shortcut, including when the left dock is collapsed
- Refined workspace chrome with keyboard shortcut hints, hover tooltips for icon-only controls, and quieter projects-panel hover and active states across search, new chat, side-panel toggles, Open in, diff close, and skill-folder actions
- Documented the inter-session collaboration / Links roadmap and the session-ref materialization design, including the planned handoff, message/follow-up, and delegation rails

## 0.1.39

- Fixed shell commands an agent runs (including git hooks) failing with "command not found" for tools installed through your login shell (Homebrew, nvm, bun, rbenv, cargo, and the like) when the app is launched from the GUI: the app now merges your login shell's `PATH` at startup so those tools resolve the same way they do in your terminal
- Fixed live views such as the session list and conversations silently drifting out of date when their update stream briefly fell behind: the server now detects a backlogged stream and resends a fresh snapshot to catch the client back up, and subscribes before taking that snapshot so no update can slip through the gap at connect time
- Fixed a record occasionally rendering blank or stale when an update for it arrived before the insert that created it, by applying such an early update as an insert instead of silently dropping it

## 0.1.38

- Added support for the Pi coding agent alongside Claude Code and Codex: install it from the setup flow, sign in with provider API keys (OpenAI, Google, Anthropic, OpenRouter, and custom providers) managed in Settings or through the terminal login dialog, pick from its live model catalog, and run full multi-turn sessions with follow-ups, forks, and cancellation
- Added a spreadsheet editor for CSV and TSV files with in-cell editing, arrow/Tab navigation, click-drag and Shift-click range selection, clipboard copy/cut/paste, row and column insert/delete, and draggable column widths, saving through the regular autosave path and staying read-only where the file tree is read-only
- Added an opt-in "Headless mode (claude -p)" setting that runs Claude non-interactively for batch and parallel work (approvals and clarifying questions are disabled there), and made each session remember the engine it started with so toggling the setting mid-session no longer breaks follow-ups and retries
- Added drag-and-drop file attachment to the message composer, which highlights and switches its placeholder to "Drop files here to attach" while a file drag is over it
- Reworked the agent picker into a two-step runtime-then-model menu with a search box for long model lists
- Added "Copy absolute path" and "Reveal in Finder" to the file tree's context menu in session scope, resolving against the session's worktree on disk
- Added a Collapse-all button to the projects panel toolbar
- Refreshed the app's visual design: the Inter typeface now ships with the app (text previously fell back to the OS font), on a unified color palette with quieter shadows and borders and refined spacing across the file tree, docks, working steps, and menus, plus a more compact empty composer
- Replaced raw crash screens with a friendly localized error view offering Retry, Reload, and Go to start, with expandable error details, a copy button, and graceful handling of repeating errors
- Moved .cbase view parsing, filtering, and sorting plus file-tree git status decoration to the Rust backend, so large vaults no longer index on the UI thread and the file tree hydrates its change badges in a single request
- Made the Worktree Directories list in developer settings appear immediately, with folder sizes computed in the background instead of blocking the whole list
- Fixed Claude runs that hit an API error (rate limit, usage or session limit) being recorded as successful completions with no output: the turn now fails with the CLI's actual message and offers a one-click Retry
- Fixed sessions staying in a "running" state forever when the agent process crashed or errored out: abnormal exits now mark the run failed and release the session immediately
- Fixed loading spinners getting stuck when a stream stalled or dropped: reconnection now distinguishes rejected handshakes (which stop after a few attempts) from transient drops (which keep retrying), leaves legitimately idle streams alone, and lets deleted sessions reject cleanly instead of erroring
- Fixed conversation messages occasionally jumping out of order after a few turns by ordering runs on server-authoritative timestamps, and cleared the sidebar's running spinner as soon as a turn finishes instead of after the background auto-commit
- Fixed a newly created session vanishing from the session list after its first reply (until reload) and duplicate rows appearing when the real session streamed in before the create request returned
- Made archiving work for sessions stuck in a running state by cancelling the orphaned run first, and kept the archive action available on every session row
- Removed the developer Feature Flags section from Settings; flags now resolve from built-in defaults with no local overrides

## 0.1.37

- Added a Media Gallery tab that shows the images and videos an agent has produced as a thumbnail grid, read from disk newest-first and gitignore-aware, scoped either to a single session's worktree or to the whole project, and opened from the new Environment popover
- Reworked the session header's scattered execution controls and the standalone rebase dialog into a single "Environment" popover that gathers the worktree-vs-local toggle, the base branch ("From") picker, the changes/review summary, gallery access, rebase, merge-into-base, git-repository initialization, and the task's ID and branch in one place
- Added a terminal-based sign-in dialog that runs the agent's login flow (Claude Code or Codex) inside an embedded terminal, so you authenticate by opening the URL it prints and entering the code, which also works over a remote server with no browser redirect needed
- Added a "Create git repository" action so a project that is not yet a Git repository can be initialized in place, after which worktree-isolated sessions and base-branch selection become available
- Added an Expand control on rendered Mermaid diagrams that opens a larger, zoomable view
- Fixed runs silently stopping when the agent emitted a tool call the CLI could not parse even after its own retry (an intermittent model-side abort): the turn is now marked failed with a clear explanation and a one-click Retry to continue from where it stopped
- Bundled the chro terminal CLI alongside the desktop app and added it to the PATH of agents the app launches, so an agent can invoke `chro task ...` by bare name to drive sub-tasks
- Added a task references popover (Uses / Referenced by) to the session composer, and cleaned up the feature-flag list now that the structured question UI and canvas terminal renderer are the default

## 0.1.36

- Reworked the Claude executor to run the agent as a real interactive terminal session, observed through Claude Code hooks plus session-transcript tailing instead of the deprecated non-interactive print mode, so the agent can pause mid-run and route permission requests, plan-mode approvals, and clarifying questions to the app while conversation streaming, persistence, and replay keep working
- Added a structured question UI for agent clarifying questions: a stepped intake that shows one question at a time with single/multi-select option rows, descriptions, a free-form "Other" answer, and Back/Skip/Continue navigation, surfaced automatically whenever a run is blocked waiting for your answer
- Added an "awaiting input" state so a blocked session shows a paused indicator instead of the running spinner across the conversation, project tree, and inbox, clearing once you answer, the wait times out, or the next turn starts
- Reworked how agent working steps render: consecutive thinking, tool calls, and progress now collapse into a single timeline whose header shows the latest reasoning line or the command/file/search being run and shimmers while live, kept collapsed by default but auto-expanded when a tool is waiting for your approval
- Added per-turn model and reasoning-effort overrides so a follow-up can switch the Claude model (and Codex reasoning effort) for the next turn while keeping the runtime fixed for the session, with pickers in the agent selector and the "@" composer menu
- Showed the logo of the agent that actually ran each session (Claude or Codex) and its current model on session tabs and recent-session rows, with brand-new sessions showing no icon until they run
- Added a right-edge message navigation rail with one tick per message that expands on hover into clickable previews so you can jump back to any earlier turn, plus a hover preview that shows a session's last exchange from its row in the list
- Restructured Settings into dedicated panes that each load their data only when opened, adding Appearance, Terminal, and Notifications sections
- Added an app-wide theme selector (System/Light/Dark) in Appearance, moved out of Editor settings, with System following the OS appearance live and becoming the default for fresh installs
- Added a Terminal settings pane to configure the integrated terminal's font family, size, and line height, applied to open terminals immediately
- Added desktop notifications when a background agent run finishes (completed or failed) or is waiting for your input, with per-event toggles and suppression while the app is focused; on macOS they show the app icon and reopen the originating session when clicked
- Added a developer-only Feature Flags section in Settings that lists each flag with its key, status, description, owner, and retire-by date and supports per-installation on/off overrides with reset actions; flag resolution honors telemetry opt-out by falling back to built-in defaults with no network request, and initial flags gate the structured question UI, a canvas terminal renderer, and inline editor-gutter diffs
- Reworked the right-side dock navigation into a single animated segmented control for Files, Search, and Git, replacing the per-panel back buttons and the magnifying-glass shortcut
- Added a project Home overview shown when opening or switching to a project, with quick actions (New session, Search files, Skills) and a list of recent sessions, so switching projects now lands here instead of restoring the last open tab
- Added a Projects/Inbox switcher in the left dock, with a cross-project Inbox that lists every session across all projects by recency over a single connection, each tagged with its project and activity status
- Added a Skills browser listing the project's workspace skills alongside your global skills, searchable and filterable by scope and provider, where clicking a skill reveals or opens its folder
- Reworked the tab bar into browser-style rounded tabs that merge into the pane content, with a New tab (+) button offering New session or Terminal, and made empty panes and project Home open directly into a ready prompt composer
- Made the "Open in" header action open the workspace in your configured external app (Cursor, Zed, VS Code, cmux, a terminal, or the file manager), and made opening in cmux focus its existing workspace for the folder instead of stacking duplicates
- Replaced the bottom-corner update popup with an update pill in the top bar that stays hidden until an update is available and then offers download, restart-to-install, or retry, with auto-update on by default in release builds
- Refined the projects tree so clicking a project name opens its Home (the chevron handles expand/collapse), added connector guide lines under expanded chats, switched to filled folder icons, and moved sort selection into a checkmarked menu
- Fixed occasional load-induced UI freezes ("all sessions locked") during git status by running git as a killable subprocess with a hard timeout instead of an uncancellable in-process call that could crawl huge untracked trees for minutes, and moved every git operation off the async runtime onto a blocking pool so slow scans and push/pull no longer stall the app
- Fixed push on a freshly-created branch failing with "no upstream branch" by always publishing with `--set-upstream`, and made push and pull honor a branch's configured remote and effective upstream so forked or unpublished branches sync to the right place
- Fixed Source Control ahead/behind badges showing an error or a swapped count for never-published branches by reporting zero until the branch is published and counting against the effective upstream
- Added a Source Control panel for individual task-run sessions (status, branches, diff, stage/unstage, commit, push, pull, and discard against that session's worktree), plus an "all changes" diff view that shows everything a branch introduced against its merge-base
- Reduced server CPU usage by sharing one recursive file watcher per worktree across all subscriptions and dropping ignored paths (`.git`, `node_modules`, `target`, and gitignored files) before the debounce buffer, so heavy build and dependency churn no longer drives CPU
- Fixed sessions getting stuck on a loading spinner (and the session list flashing to "loading" on remount) by deduplicating WebSocket subscriptions behind a ref-counted, endpoint-keyed shared connection registry that reuses the live socket and keeps cached data across consumer churn
- Capped how many git operations run at once so bursts of status, diff, and branch-status polling across many sessions queue briefly instead of flooding the blocking pool
- Fixed long Markdown tables so they scroll within their own box instead of widening the whole message, with a sensible minimum cell width
- Fixed the conversation pane sometimes getting stuck on a loading spinner by ensuring history replay always resolves, with a safety timeout for wedged or half-open streams
- Fixed a crash ("Maximum update depth exceeded") from the loading shimmer, notably while a run was being cancelled, and a brief flash of the full project file tree when switching between sessions
- Refined menus, popovers, and dropdowns with softer rounded corners and lighter shadows, and added subtle fade transitions when switching dock panels and views (respecting reduced-motion preferences)

## 0.1.35

- Fixed Claude Code and Codex being detected as "not installed" on Windows when their CLI was installed under a Node version manager (fnm, nvm-windows, Volta) or an npm global prefix whose directory is only added to `PATH` by the PowerShell profile, by reading `PATH` from the user's dot-sourced PowerShell `$PROFILE` (pwsh and Windows PowerShell) during CLI discovery
- Unified Claude/Codex discovery onto the single layered resolver so install detection, version probing, MCP status, and execution all resolve the binary the same way, removing the duplicated per-tool location lists

## 0.1.34

- Fixed the Windows desktop app failing to start its `chro-server` sidecar with a "VCRUNTIME140.dll was not found" error on machines without the Visual C++ Redistributable, by statically linking the C runtime into the sidecar binary

## 0.1.33

- Added structured task/session context references, storing prompt references in `task_context_refs`, exposing context refs and referenced-by RPC/CLI surfaces, and preserving `<context>` prompt tags for executor compatibility
- Added a desktop `Refs` popover in the session header that shows outgoing session references and incoming "referenced by" relationships, with linked task/session rows
- Added CLI support for attaching referenced sessions to new tasks and follow-ups, plus `chro task refs` and `chro task referenced-by` for inspecting the reference graph
- Fixed the file tree scope for session tabs whose route key is a task slug by resolving it to the task UUID before subscribing to task runs
- Fixed project switching from killing live terminal PTY sessions by only recycling terminals that were opened before their project UUID resolved
- Fixed release checks by applying Rust formatting and aligning shared React/TypeScript dependency versions across workspaces
- Documented the Remote SSH/app-server architecture for future VS Code-style remote workspace support

## 0.1.32

- Migrated the desktop app from Electron to Tauri 2, so it now ships as a native Rust shell running on the system WebView instead of a bundled Chromium + Node runtime; auto-update, the dynamic tray badge, the `chro://` deep-link handler, and the custom asset protocol were reimplemented natively while the React renderer stays behind a compatibility shim
- Added a right-side dock that can hold Files, Search, and Source Control independently of the left dock, with the toggle chrome living in the project tabs header
- Added a Projects panel listing each project's chats with inline archive, new-chat, drag-to-reorder, and "open another project" actions
- Added an Obsidian-style in-file find bar for Cmd+F, with previous/next navigation and live match highlighting across file content, titles, and frontmatter
- Replaced the global command-palette search overlay with a dockable Search panel and a dedicated search shortcut, so file search results live alongside the other workspace panels
- Rebuilt conversation history with an incremental flatten cache that reuses array references and only rebuilds the slices whose entries actually changed, making session rendering and live streaming smoother
- Reworked agent CLI discovery with a layered resolver that honors an environment override, probes known install locations in order, and refreshes PATH from a login shell, so apps launched from Finder reliably find Claude/Codex binaries installed via Homebrew or NVM
- Fixed release packaging for the Tauri desktop app, including the update manifest repository, updater signing artifacts, Windows installer output, bundled CLI web frontend build, and removal of the unused Argos workflow from OSS sync

## 0.1.31

- Unified the desktop userData directory with the Rust server's default DB path so the desktop app and `chro` CLI now share a single SQLite database, with chained migrations that flatten earlier legacy layouts down to `<appData>/chro/`
- Made project switching (header tabs and project switcher dropdown) navigate to the project's persisted focused tab instead of overwriting the saved layout with a stray "new session" tab on every reopen
- Introduced a shared `path_resolve` helper and reworked file/filesystem/task-run RPC endpoints to normalize absolute paths against project and task-run worktree roots, so URLs and docs pasted or emitted by agents now open correctly
- Added a split-drop preview overlay while dragging a tab so the target split region is highlighted before the drop
- Removed the unintended inner rounded corners on the prompt editor's text area
- Fixed `chro task logs` (and `GET /rpc/tasks/{id}/transcript`) showing only the user prompt by parsing each stdout entry as an independent stream-json line instead of concatenating chunks into a single newline-keyed buffer

## 0.1.30

- Added a project tab header that switches the entire workspace (file tree, sessions, tab layout) per project, with close-on-hover, a "+" dropdown for opening additional projects, and auto-generated color avatars
- Added in-editor HTML preview for `.html`/`.htm` files with a Preview/Raw toggle, manual reload, and path-based asset endpoints so relative `<link>`/`<script>`/`<img>` references resolve to sibling files in the workspace, project, or task-run worktree
- Kept terminal PTY sessions alive across project tab switches so returning to a project restores its running shells instead of starting fresh
- Rendered Markdown table header rows in bold and made cell clicks place the cursor at the click position instead of selecting the whole cell
- Applied the correct workspace window bounds immediately after opening a workspace (no longer inheriting the onboarding window size) and raised the workspace-mode minimum width from 840px to 1100px
- Focused the existing window when reopening an already-open workspace and recycled the onboarding window into the workspace window to avoid stray empty windows
- Fixed assistant output disappearing when Claude returned unrecognized content block types (e.g. `server_tool_use`) by adding an `Unknown` fallback variant so the rest of the message still deserializes

## 0.1.29

- Reworked the desktop workspace into a tabbed pane layout with draggable tabs, split panes, per-project layout persistence, and a resizable/collapsible left dock for Files, Sessions, Search, and Source Control
- Added an integrated terminal tab backed by PTY WebSocket sessions, including xterm rendering, resize/input handling, restart support, and server-side cleanup on shutdown
- Added skill selection in the prompt editor: type `/` to discover workspace/user `SKILL.md` files, attach skills to prompts, and materialize selected skill instructions for task runs and follow-ups
- Added multi-root file browsing with "Add Folder to Project", persisted extra roots, arbitrary workspace file/binary reads, and task-run scoped file tabs for opening files from an agent worktree
- Updated task CLI and server endpoints to use task IDs/slugs by default, add `--run N` selection for cancel/diff/merge/rebase, and make `chro task logs` print the task transcript
- Improved session UX with URL/tab sync, running-session badges, file drag-to-prompt context attachments, raw Codex reasoning stream rendering, and broader session/context tests

## 0.1.28

- Updated the Codex executor to `@openai/codex@0.125.0` and migrated it to the new thread/turn app-server protocol
- Suppressed noisy Claude `System: status` protocol messages from conversation logs
- Added Playwright and Argos visual smoke tests for the desktop app

## 0.1.27

- Added target branch to `chro task status` output

## 0.1.26

- Added `chro task rebase` command to rebase a task run branch onto a new base (defaults to the run's target branch)
- Added Chro CLI skill for AI agent integration (`skills/chro/`)

## 0.1.25

- Fixed desktop app "Failed to fetch" error when executing tasks by adding `x-perf-request-id` to CORS allowed headers
- Fixed desktop app unintentionally opening a browser window on startup by adding `--no-open` server flag

## 0.1.24

- Added "Skip for now" option to onboarding provider selection, allowing users to enter the workspace without configuring an agent
- Added auth polling cleanup with timeout to prevent leaked intervals on the onboarding screen
- Fixed onboarding screen redirecting to workspace prematurely when a saved executor exists but auth has not been skipped
- Fixed Rust code formatting in CLI module (`cargo fmt`)

## 0.1.23

- Added CLI task management commands (`chro task list`, `create`, `run`, `logs`, `cancel`, `diff`, `merge`)
- Added CLI client module for communicating with the local Chro server via HTTP
- Added `--project` flag to CLI for specifying a git repository path
- Fixed executor selection not persisting immediately in settings panel
- Removed redundant `updateExecutorProfile` call from auth login flow

## 0.1.22

- Unified versioning across Desktop and CLI into a single product version
- Added CHANGELOG gate to release process: releases require a changelog entry before tagging
- Release notes are now automatically extracted from CHANGELOG.md and used as Git tag annotations and GitHub Release body
- Changed CLI release workflow from manual dispatch to tag-triggered, firing alongside Desktop on the same `v*` tag
- Added timestamp-tag filter to prevent legacy CLI tags from triggering Desktop builds
