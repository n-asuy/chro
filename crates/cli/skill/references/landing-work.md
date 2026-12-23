# Landing a session's work

Use this when you are asked to review, merge, or tidy up what a session
produced: your own when it is done, or one you delegated or are overseeing.

## Review

First check the session's access mode. For a shared checkout, inspect the
reported paths and Git status directly in that directory. Verify changes
against the handoff brief and existing edits. There is no child branch to
merge or rebase. The branch workflow below applies to isolated sessions.

1. Read what merging would bring in, file by file, before deciding anything
   (guide section "Land work"). A change you have not read is not reviewed.
2. Read the session's last turns to learn what it claims it did and how it
   checked it (guide section "Watch another session"). Compare the claim with
   the diff; a claim the diff does not show is a finding.
3. Run the project's own checks in the session's worktree, the path the
   session shows, with your own tools. Do not merge on the session's word that
   its tests pass.

## A cloud result waiting

When a session ran a turn in the cloud while its checkout changed here, the
result waits (guide section "Take back a cloud turn's result"). Read which
files each side changed before choosing. Merge when the two sides touch
different work; keep or replace only when the user said which side wins,
and say which side you set aside and where it is kept.

## Fix before merging

- Small corrections: make them yourself in the worktree with git, and commit
  them on the session's branch. chro has no commands for staging or
  committing; git does that.
- Anything larger: send the session what is wrong and why, and wait for it
  (guide section "Talk to a session"). Its agent knows the change best.
- When the target branch moved on, rebase first. If the rebase stops on
  conflicts, resolve them in the worktree, or give the rebase up and tell the
  user which files conflict (guide section "Land work").

## Merge and clean up

1. Merge only what you reviewed, with a message that says what the change
   does, not what the session was called.
2. Archive the session once its work is merged and nothing is left open
   (guide section "Archive or delete a session"). Delete only when the user
   asks; look at what the delete removes first, and stop if it would lose
   uncommitted files nobody asked you to throw away.
3. Tell the user what was merged, into which branch, and what you left out.
