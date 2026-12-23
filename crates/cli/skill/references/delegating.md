# Delegating work to other sessions

Use this when the user asks you to delegate, or when the work splits into
parts that can run at the same time. In a chro session "delegate" means a chro
session. The user can watch and steer it, and chro wakes you when it finishes.

Commands: guide section "Hand work to another session".

## Your role

Once you delegate, you coordinate: you split the work, write the briefs,
review what comes back, and integrate it. Do not also implement a part you
handed out. If the user named which agent should implement, pass that agent
when you delegate and keep design and review for yourself.

## Changing the coordinating session (PMO)

Use the guide section "Transfer a session to another parent". First check
that the running version offers the command. A note, transcript reference,
or message to a session leaves its reporting relationship unchanged.

1. Identify the successor and record the outgoing PMO's direct children,
   including their IDs, current parent, work in flight, pending approvals,
   commits, evidence and remaining decisions. Include independent sessions
   only when explicitly in scope. Leave grandchildren with their own leads.
2. Give the successor the brief and evidence. State which actions still need
   permission. A handover grants no new authority. Keep the outgoing PMO open.
3. Move each idle child once with its observed parent as the precondition.
   Skip the successor itself, its ancestors, and sessions already under it.
   Let busy children settle. On a conflict, inspect all sides again and
   reconcile the roster before trying another move. Record partial progress.
4. Inspect the old and new child lists and each child's parent. Check the
   sidebar with nested delegations enabled. The next completion goes to the
   successor. Read previous results at their original parent and account for
   any pending reports there. Verify the next real report when it arrives.
5. Report transferred and outstanding sessions separately. Archive the old
   PMO only on explicit instruction after verifying the handover.

## Before you delegate

1. Choose a checkout using "Hand work to another session" in the guide.
   Keep the default separate worktree for parallel implementation or a
   reproducible review. Commit what that child needs first. For a live
   review of local edits, choose the shared read-only option with Codex.
   For a sequential handoff, choose shared editing, describe existing edits
   and what to preserve, then end your turn so the child can take over.
   Do not wait in the same turn or send parallel writers to that checkout.
2. Split so that no two sessions edit the same files. Shared files (an index,
   a lockfile, a migration sequence) belong to exactly one session, or to you
   at integration time.
3. Decide what "done" means for each part before you write its brief.

## The brief

A delegated session starts with a digest of your session and your brief. It
has not seen your reasoning and cannot ask you a question cheaply, so the
brief has to stand on its own. Write these parts, in this order, and nothing
else:

1. **Task**: one outcome, stated as the result you want.
2. **Done when**: checks the session can run itself (a test command, a page
   that renders, a file that exists).
3. **Scope**: the files or directories it owns, and what it must leave alone.
   Name the sessions working beside it and what they own.
4. **Limits**: every restriction the user put on you applies to the sessions
   you start, and they do not inherit it unless you write it down. State what
   is forbidden (for example pushing, deploying, sending messages, deleting
   resources, touching production) and say that anything outside the limits
   is reported back, not attempted.
5. **Report**: ask for the final message described in
   [delegated-session.md](delegated-session.md), and say that it must be
   written even when nothing was committed.

Keep it short. A brief that repeats general rules at length hides the task.
Long briefs go in through stdin.

## While they run

Do not poll. When every session you delegated has finished, chro wakes you
with one message that carries their results. Spend the time on work that does
not depend on them, or end your turn.

If you are woken because a delegated session is stuck on an approval, inspect
it and answer it when it falls inside what the user asked you to oversee.
Leave it for the user when it does not.

To change a running session's direction, send it a message instead of
starting a replacement (guide section "Talk to a session").

## When results arrive

For each result:

1. Read the report. If the result is empty, read the session's conversation
   (guide section "Watch another session") before deciding anything. Do not
   treat an empty result as a finished task.
2. Check the evidence yourself: look at the diff, run the check named under
   "Done when", open the screenshot. A report is a claim until you have.
3. If something is missing, send that session a message that names the gap
   precisely and what would close it. Do not redo the work in your own
   worktree.
4. Check the session's access mode first. Review shared work in place and
   skip merging it. Integrate separate branches one at a time and run the
   project's checks after each one.

## Your own report

Tell the user what was delegated, what each session produced, what you
verified yourself, and what is still open. Name sessions by title; an id alone
tells the user nothing.
