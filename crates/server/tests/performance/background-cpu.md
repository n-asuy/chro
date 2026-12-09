# Embedded-server background CPU reproduction

Run this on macOS with separately built integration, `chro-rs aff686d1`, and
fixed desktop binaries. Build on Spark, with release line tables enabled and
stripping disabled. The macos-cross driver does not forward arbitrary Cargo
environment variables; these Cargo config overrides have the same effect:

```sh
opdev /tmp/chro-cpu-evidence/cross/build.sh build -p app --locked \
  --target-dir target/server-background-cpu -j 4 \
  --config 'profile.release.debug="line-tables-only"' \
  --config 'profile.release.strip="none"'
```

The temporary driver is an isolated copy of the installed macos-cross driver,
using a session-specific Spark source directory and the CMake-enabled image
needed for speech workspace gates. It skips the installed driver's **local**
`cargo fetch`; existing dependency clones are copied to Spark instead.

## Prepare a disposable seed

Copy `db.sqlite`, its WAL and SHM, and `config.json` from the normal Chro data
directory into a mode-0700 `/tmp/perf-data`. Never open the live database for
writing. Check/recover the **copy**, disable `automations.enabled` in the copy,
and save a checkpointed `seed.sqlite`. In the copied config, set
`archived_worktree_limit_gb` to zero, remove `github_token`, and mark
`chro:onboarding:v1:complete` in `ui_state`. Preserve projects, tasks, runs,
open-project tabs, and their original source paths. Do not copy cloud sign-in,
mobile pairing credentials, or browser profiles.

The harness restores that same seed into `/tmp/perf-data/backend` before each
launch. It disables worktree expiry, uses failing CLI overrides for agent
probes, and launches with `--data-dir /tmp/perf-data`. Keep the normal app
running; verify the isolated embedded server uses a port other than 4310.
Do not continue the terminal-install onboarding step or accept keychain
prompts. Check `/usr/local/bin/chro` before and after.

## Run the identical workload on each binary

```sh
CHRO_CPU_PROBE=1 opdev python3 \
  crates/server/tests/performance/measure_idle_desktop.py \
  /absolute/path/to/chro-gpui integration
```

Use distinct labels for the baseline and fix. Run measurements sequentially,
since they intentionally share the same disposable profile.

After the embedded server appears, the harness submits one unresolved relative
file reference through the real task `probe-paths` endpoint. This is the same
endpoint used to decorate conversation text. It does not create a file or
change a project. The task is selected deterministically from the copied
active project's existing worktree runs. Omitting `CHRO_CPU_PROBE` measures a
simple launch without that demand.

The old name fallback enumerates all registered checkouts. Each cold lookup
builds names and recent-commit statistics and permanently attaches worktree
and git-metadata listeners. On macOS, each old listener repeatedly snapshots
its tree every 250 ms. A simple launch with two pollers therefore does not
reproduce a live process that has already acquired dozens of pollers.

Record CPU every five seconds for 600 seconds. The summary's settlement time
is the first observed server sample below 20% for which every later sample
also remains below 20%; `null` means it did not settle in the window. CPU is
macOS `ps` percent, where 100% represents one core. Raw CPU time is retained
alongside it. The harness captures three-second `sample` profiles around
60, 360 and 595 seconds and saves local dev-events and perf logs.

Compare registered/open project counts, existing source roots, retained
worktree paths, watcher thread counts, outstanding probe work, and the active
stacks. The copied records still reference the original repositories, so
filesystem activity from the normal app's agents is shared. The isolated
app deliberately does not resume those agents, cleanup, or saved automations.

The harness only terminates the UI and embedded server PIDs it launched.
Keep databases, tokens, dev-events, and detailed profiles private; commit only
aggregated results and this reproduction code.
