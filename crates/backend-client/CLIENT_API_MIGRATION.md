# W6 typed backend API consolidation

The typed HTTP catalogue and WebSocket feed producers now live in
`crates/backend-api`. The shared crate depends on backend-protocol,
server-contract and the portable ui-core host contract, never on shell.

- Shell backend.rs and feeds.rs only re-export the shared implementation.
- Native `BackendClient` is a type alias for `backend_api::Backend<NativeHttp>`.
  Construct it with `native_client(url)` or
  `native_client_with_bearer(url, token)`.
- Native HTTP futures remain Send. Native WebSockets use HttpTransport.
  The existing browser WebTransport supplies HTTP and WebSocket I/O through
  the same host contract. Authentication and origin handling stay in adapters.
- Feed protocols, deadlines, reconnects, decoding and error policy have one
  implementation. Native standalone feed implementations were removed;
  their protocol tests now exercise the shared producers.
- Native clients can issue HTTP calls on a Tokio executor. Feed and polling calls also
  require the installed shared DriverRuntime and its local task executor,
  as shell drivers already do. Fixtures and the cold-start example install
  a Tokio clock and LocalSet.

## Runtime integration

The service runtime lives in `backend-api/src/rt.rs`. Shell re-exports that
runtime and its public test support, so feed producers, consumers, scopes and
clock installation use exactly the same types and thread-local runtime.
Shell's duplicate runtime file was removed. `spawn_detached` lets the shared
UI-state writer keep retryable revisions after its window scope stops.

## Verification on Spark, 2026-12-11

All commands ran through `opdev ~/.claude/skills/macos-cross/build.sh`.
Long jobs used `start <arguments>` and `wait <job-id>` with the same wrapper.
The first detached invocations stopped before producing logs; the initial
characterization test was retried as a direct build.sh test invocation.
No Cargo command ran on the Mac and no desktop application binary was built.

| Arguments to build.sh | Result |
| --- | --- |
| `test -p backend-api -p backend-client --locked` | 14 shared unit tests, 26 native unit tests, 90 integration tests passed; 6 real-server tests ignored |
| `check -p backend-api -p backend-client --all-targets --locked` | Passed |
| `clippy -p backend-api -p backend-client --all-targets --locked -- -D warnings` | Passed |
| `check -p backend-api --target wasm32-unknown-unknown --locked` | Passed |
| `check --manifest-dir apps/web -p backend-api --target wasm32-unknown-unknown --locked` | Passed with the web workspace's nightly toolchain and lockfile |
| `check -p shell --all-targets --locked` | The extraction-only check identified runtime wiring subsequently completed by the integrating parent |
| `fmt --all --locked -- --check` | Cargo fmt rejects --locked; formatting is the sole flag exception |
| `fmt -p backend-api -p backend-client -- --check` | Passed |
| `fmt --all -- --check` | Failed on unchanged files outside this task: iOS, db, events, server, server-contract, other shell files and executors; no owned file appeared in the formatter diff |

The initial characterization test was committed before extraction
(e7d1b6cd). Its first execution failed because the fixture omitted the required
UiStateWriteRevision.database field. The fixture was corrected; the standalone
shared tests then verified revision writes, conditional 304 reads and deadlines.
Migrated stream fixtures explicitly gate subsequent frames so assertions about
incremental updates do not depend on socket scheduling or batch boundaries.

The requested audit session read returned only its user prompt. The duplicate
catalogues and product callers were independently verified from source.

Final native test log: job 20261211-232704-36925. Final clippy log:
20261211-232755-44205. Native check log: 20261211-232755-44204.
Logs live under ~/.cache/macos-cross/jobs/<job-id>/log.

Captured final test summaries (job 20261211-232704-36925):

```text
test result: ok. 14 passed; 0 failed; 0 ignored
test result: ok. 26 passed; 0 failed; 0 ignored
test result: ok. 90 passed; 0 failed; 6 ignored
```

The scoped formatter passed in job 20261211-233127-95117. The full formatter
failure is recorded in job 20261211-233029-82868. All files listed by its
`Diff in` messages are unchanged from the branch base
4fb379420171c686653437f284bdade91861f0f5. No out-of-scope source was formatted
back into this checkout.
