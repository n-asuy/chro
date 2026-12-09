# Operating the app for the user

Use this when the user asks you to do something they would otherwise do in
the chro app: open a session, show a panel, change a setting, look after the
machine's worktrees, hosts, or paired phones.

## Show something in the window

1. Open what was asked for and read the tabs the window answers with
   (guide section "Drive the desktop window"). The answer is the proof that
   the window shows it; do not report success without it.
2. If no window answers, start the app and try once more (guide section
   "Rules"). With several windows open, pick the one for the project at hand
   rather than the most recent.
3. To check a detail the tabs do not show, such as which item is selected or
   whether a button is enabled, read the accessibility tree.

## Change a setting

1. List the settings and pick the key whose help matches the request
   (guide section "Agents and settings"). Do not guess a key.
2. Set it, and read back the value the answer reports. If it is refused,
   the error names the values it takes.
3. Settings that change how agents run (launch flags, MCP servers, the
   question tool) and secrets are not available here. Tell the user where in
   the app's Settings to change them instead of looking for a way around it.

## Remove things

Removing worktrees, a remote host, a paired phone, or a session cannot be
undone from chro.

1. Run the dry run, or list first, and read what would go
   (guide section "Keep the machine tidy").
2. Remove only what the user's request covers. chro never removes a
   worktree a session still works in, nor one no session here knows, which
   may belong to another chro profile on the same machine. Do not work around
   either by deleting the directory yourself.
3. Report what was removed and the space it freed.

## Pick an agent or model

When the user names a model or effort level, look it up in the agent list
and pass the id it shows (guide section "Agents and settings"). If the agent
is not installed, say so; do not fall back to another agent silently.
