mod archived_worktree_limit;
mod automation_runs;
mod cloud_turns;
// Its stand-in agent CLI is a shell script.
#[cfg(unix)]
mod delegation;
mod fake_hermes;
mod interrupting_message;
mod log_replay_stream;
mod merge_auto_archive;
mod merge_behind_target;
mod provisioning_failure;
mod queued_message_start_failure;
mod remote_host_turns;
mod remote_hosts;
mod runtime_config;
mod session_delete;
mod session_exchange;
#[path = "../session_scope_diff.rs"]
mod session_scope_diff;
mod session_sweep_identity;
mod support;
mod worktree_restore;
