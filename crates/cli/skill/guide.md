# chro CLI

`chro` drives the chro app that is running on this machine. Inside a chro session it acts as that session: `self` is you, `parent` is the session that delegated you, and everything you do is attributed to you.

## Rules

- Read results as JSON. Output is one JSON envelope when stdout is not a terminal (`--json` forces it): `{"ok": true, "result": ...}` or `{"ok": false, "error": {"code": ..., "message": ..., "next": [...]}}`.
- Branch on `error.code`, never on message text. `error.next` lists complete commands to run next.
- If a command reports `runtime_not_running`, run `chro open` and retry. If it reports `unreachable` after a command that changes something, run the command in `error.next`: it repeats the request with the same request id, so it cannot act twice.
- `chro schema` lists every command, flag, selector, error code and exit code. Use it instead of guessing a flag.

## Resident backend

`chro backend status` shows the server identity, uptime, running turns and WebSocket connections even when the desktop window is closed. Only the user can read server logs or manage the process. An agent session token cannot perform those operations.

```bash
chro backend status --json
chro backend logs --lines 100 --human
chro backend drain
chro backend stop
chro backend restart
chro backend restart --now
```

Logs default to 200 lines and return up to 2000. Drain schedules shutdown at the first idle point and keeps accepting turns until then. Stop interrupts active turns. Restart waits for drain (or requests stop with `--now`) and reports how to start the next server if the launcher has not already replaced it.

## Selectors

- Session: `self`, `parent`, a slug (`ab12cd34`), a unique slug prefix of 3+ characters, or a full id.
- Project: a slug, a full id, or `path:<absolute dir>`. Commands that need a project default to the repository of the current directory.

## Hand work to another session

Delegate a piece of your work. The new session starts at once with a digest of yours. When every session you delegated has finished, you are woken with their results in one message, so do not poll.

```bash
chro session delegate --prompt "Write integration tests for the login redirect in crates/server"
```

Long briefs read from stdin with `--prompt -`:

```bash
chro session delegate --prompt - < brief.md
```

Pick the agent that does the work with `--agent`, as for `session new`:

```bash
chro session delegate --prompt "Review the retry logic in crates/local-runtime; read only" --agent codex
```

Local Git delegations normally start in a separate worktree at the parent's
committed branch. To inspect uncommitted files in the parent's live checkout,
use `--workspace same`. This selects Codex in its read-only sandbox with
approvals disabled. A different agent is refused for this mode. The child
can read while you work, so files may change during review.

```bash
chro session delegate --workspace same --prompt "Review the staged and unstaged changes"
```

To hand off editing in that checkout, add `--edit`. The child waits for
active writer turns in this Chro runtime to finish. **End your turn after
delegating.** Waiting for the child from the current turn would block it.
External editors and terminal processes are outside this coordination.

```bash
chro session delegate --workspace same --edit --agent claude --prompt "Finish the sidebar fix and report the changed paths"
```

Both modes require a local Git checkout on a branch. They preserve the
checkout across follow-ups and changes of reporting parent. A missing or
switched checkout is an error. `session show` reports `delegated_workspace`
as `same` (review) or `same_edit` (edit). Shared children have no separate
merge target and Chro skips their automatic commit. The parent keeps its
usual end-of-turn commit behavior. Review the changes in the shared directory.

Run the new session somewhere else with `--location`: `computer` (the default), `cloud`, or a remote host by the name or id it has in Settings. A remote host runs its own Hermes agent with its own tools and files, so the session gets no worktree or diff here; brief it with everything it needs. Remote hosts are a beta the user turns on in Settings.

```bash
chro session delegate --prompt "Check disk usage on the ops box and summarize" --location ops-box
```

If a delegated session stops on an approval, you are woken with the approval id. Inspect it and answer it, or leave it for the user when it is outside what you were asked to oversee. You cannot answer approvals of your own session.

```bash
chro approval show <approval>
chro approval respond <approval> --approve
chro approval respond <approval> --deny --reason "use the existing helper instead"
chro approval respond <approval> --answer "Which database?=sqlite"
```

## Transfer a session to another parent

Inspect the child first. Move it with the parent you observed as `--from`,
or use `--from none` when its parent is null. The destination must be an
unarchived session in the same project. The child must be idle with an empty
queue. A session cannot become its own parent or move under its descendant.

```bash
chro session show <child>
chro session reparent <child> --from <old-parent> --to <new-parent>
chro session reparent <independent-session> --from none --to <new-parent>
chro session show <old-parent>
chro session show <new-parent>
chro session show <child>
```

A successful move returns the child's updated view. Check its parent and
both child lists. Future approvals and completion reports follow the new
parent. Earlier reports stay with the old one, including pending reports.
The move starts no turn and preserves the transcript, worktree and agent.
With nested delegations enabled, the sidebar follows the new parent.

On `parent_changed`, re-read the child and reconcile the change before
retrying. On `session_busy`, wait for idle and allow the last report to finish before retrying. For a PMO handover, move
the direct children individually, skipping the successor itself. Leave the
outgoing PMO open unless explicitly asked to archive it.

## Watch another session

```bash
chro session show <session>
chro session wait <session> --for idle --timeout 30m
chro session wait <session> --for settled
chro session read <session>
chro session read <session> --since <cursor>
chro session read <session> --format markdown
```

`wait --for idle` returns when no turn is running and nothing is queued; `--for input` when the session is stuck on an approval or question; `--for settled` on whichever comes first. A timeout exits with code 6 and `error.code` `timeout`.

`read` returns entries with cursors; pass the last `next_cursor` as `--since` to get only what is new.

## Talk to a session

```bash
chro session send <session> --prompt "Also cover the logout path"
```

A message to an idle session starts a turn. A message to a busy session waits in its queue and runs when the current turn ends; add `--no-queue` to fail with `session_busy` instead.

To change a session's direction instead of waiting, add `--now`: the current turn stops and the message runs next, ahead of anything already queued.

```bash
chro session send <session> --prompt "Stop; the bug is in auth.rs, not the router" --now
```

Attach files and context the way the composer does: `--image` shows an image file to the agent (repeatable; PNG, JPEG, GIF, WebP, BMP or SVG up to 20 MB), and `--ref` attaches another session's transcript as context. `session new` takes the same flags.

```bash
chro session send <session> --prompt "This dialog overflows; fix it" --image ~/Desktop/dialog.png
chro session send <session> --prompt "Use the approach from this session" --ref <other-session>
```

`chro session show <session>` lists the queue with each message's id. Take one back before it runs with `unqueue`, which accepts the id or a unique prefix of 3+ characters:

```bash
chro session unqueue <session> <message>
```

## Leave a status line

Update your note at checkpoints: after a repro, a fix, a test run, a handoff, or when blocked. People see it on your session's row.

```bash
chro session set self --note "fix implemented; running integration tests"
```

## Rename a session

```bash
chro session set <session> --title "Login redirect tests"
chro session set <session> --icon bug
```

## Archive or delete a session

Status `cancelled` archives a session (it leaves the list); any other status brings it back. Deleting removes the session and the worktrees only it uses; its branch and run logs stay. A session that is working, or has messages queued, must be cancelled first. Always look at what a delete removes before deleting.

```bash
chro session set <session> --status cancelled
chro session set <session> --status pending
chro session delete <session> --dry-run
chro session delete <session>
```

## Schedule work

When someone asks for something "every morning", "each weekday" or "every 30 minutes", create an automation instead of promising to remember. Each run is a turn in a session (this one with `--session self`, otherwise the automation's own). Only runs that report something, or fail, reach the inbox: on a run with nothing to report, the agent answers `NO_REPORT`.

```bash
chro automation create --prompt "Check the deps for security fixes; report only new ones" --weekdays 09:00
chro automation create --prompt "Is the deploy done? Stop once it is" --every 10 --session self
chro automation create --prompt "Run the e2e suite" --daily 02:00 --precheck "git fetch -q && ! git diff --quiet origin/main@{1} origin/main"
chro automation list
chro automation show <automation>
chro automation run <automation>
chro automation pause <automation>
chro automation edit <automation> --weekly mon@10:00
chro automation remove <automation>
```

Schedules: `--every <minutes>`, `--daily HH:MM`, `--weekdays HH:MM`, `--weekly mon@HH:MM`, `--at <RFC 3339 time>`, `--rrule <rule>`. Times are wall-clock in `--timezone` (default: this machine's). `--precheck` runs first in the project and skips the run unless it exits 0. `--notify reported|always|failed|never` picks which runs reach the inbox.

## Start and land sessions from a terminal

```bash
chro session new --prompt "Add JWT validation to crates/server"
chro session new --prompt "Profile the build" --agent codex --effort high
chro session list --state running
chro session cancel <session>
chro project list
chro project add ~/src/api
chro skill install
```

## Land work

`diff` shows what merging would bring into the session's target branch: its worktree, uncommitted work included, against the merge base. Stage, commit, push, pull and switch branches with git itself in the worktree that `session show` reports; chro has no commands for them. `merge` merges the branch into its target. When a rebase stops on conflicts, resolve them in the worktree with git, or give the rebase up with `--abort`.

```bash
chro session diff <session>
chro session show <session>
chro session merge <session> -m "feat: add JWT auth"
chro session rebase <session> --onto main
chro session rebase <session> --abort
```

## Take back a cloud turn's result

A turn that runs in the cloud brings its result back to the session's checkout. If the checkout changed while the turn ran, the result waits for a choice instead. `result` lists the files each side changed; `resolve` merges the result into this computer's changes (`--merge`), takes it and sets this computer's changes aside (`--replace`), or keeps this computer's changes (`--keep`). Nothing is lost either way: the side not taken stays under a ref. A merge reports the files left with conflict markers; resolve them in the worktree with git.

```bash
chro session result <session>
chro session resolve <session> --merge
chro session resolve <session> --keep
```

## Agents and settings

`agent list` names each agent `--agent` takes, whether its command line tool is installed here, and the models and effort levels `--model` and `--effort` accept with it; use it instead of guessing a model id. `agent mcp` asks an agent which MCP servers it is configured with and whether they connect.

```bash
chro agent list
chro agent list --refresh
chro agent mcp claude
```

Settings are named by key (`agent.default`, `appearance.theme`, `editor.font_size`, `notifications.enabled`, ...). `agent.default` is the agent a session runs with when `--agent` names none, the same default the composer's picker sets. `settings list` shows each with its type, value and default; `set` checks the value against that type and open windows follow at once; `reset` restores the default. Secrets, phone pairing and the flags agents are launched with are not settings here and stay in the app.

```bash
chro settings list
chro settings get appearance.theme
chro settings set agent.default codex
chro settings set appearance.theme dark
chro settings set editor.font_size 16
chro settings reset editor.font_size
```

## Keep the machine tidy

`worktree list` shows the worktrees chro made and whether a session still works in each (`active`), all of its sessions ended (`finished`), or no session here knows it (`unowned`); `--sizes` measures them, which is slow on large checkouts. `worktree clean` removes finished worktrees only. It never removes an active one, nor an unowned one: the worktree directory is shared by every chro profile on the machine, so an unowned worktree may be another one's. Run it with `--dry-run` first to see what goes and the space it frees.

```bash
chro worktree list --sizes
chro worktree clean --dry-run
chro worktree clean
chro worktree clean <path>
```

Remote hosts take delegated sessions (`session delegate --location <host>`). Adding one probes it with its key first; pass the key on stdin with `--key -` so it stays out of the process list. Hosts are a beta the user turns on in Settings.

```bash
chro host list
chro host add ops-box http://ops-box:8642 --key - < key.txt
chro host check ops-box
chro host set ops-box --disable
chro host remove ops-box
```

Paired phones can be listed and unpaired; pairing a new phone needs its camera, so it stays in the app.

```bash
chro device list
chro device revoke <device>
```

## Drive the desktop window

`desktop` commands act on one open window: the most recent one, or the one picked with `--window-id`, `--instance-id` or `--ui-project-id`. `open` brings it forward and shows a session, a project, or a settings section, optionally with a right-dock panel; it answers once the window shows it, with the window's tabs. `action` runs a window action as its menu item would. `tree` prints the window's accessibility tree, every control with its role, label and state, to check what the window shows.

```bash
chro desktop open session:<session> --panel git
chro desktop open project:<project>
chro desktop open settings:editor
chro desktop open home
chro desktop action next-tab
chro desktop action toggle-pane-maximize
chro desktop project
chro desktop tree
```

## Browser client

`chro web` opens the running server in a browser using a single-use URL that expires after 60 seconds. `chro web --print-url` prints the URL instead (JSON envelope unless `--human` is set). The browser receives an HttpOnly session cookie. Set `CHRO_WEB_BUNDLE` on the server to the web build directory containing index.html, JavaScript and wasm files. The npm launcher starts the same server and opens a handoff unless `--no-open` is supplied.

For a TLS-terminating proxy, set `CHRO_WEB_ORIGIN=https://your-host` on the server. This trusted public origin controls Secure cookies and browser origin checks; the server does not trust forwarded headers. Browser sessions last until server restart (or eviction after 128 sessions). Handoffs expire after 60 seconds.
