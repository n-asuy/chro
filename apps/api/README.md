# @chro/api (Rust)

Rust-based Cloudflare Worker for chro's public endpoints. It owns the Cloudflare D1 schema (`migrations/`); the staff admin reads the same database and makes the staff-only changes (waitlist status, issuing invite codes).

## Features

- Workers-rs runtime with the shared `worker-build` pipeline.
- D1 (`APP_DB`) stores:
  - `waitlist_entries` – emails + metadata collected from the marketing site.
  - `invite_codes` / `invite_claims` – gated access for early adopters.
  - `feedback` – in-app feedback submissions (category, message, app context).
  - `users` – accounts from an earlier sign-in flow; nothing writes it any more.
- Public JSON endpoints, no authentication:
  - `POST /feedback` – Stores desktop feedback and posts it to Slack. Body: `{ "category": "feedback" | "bug" | "feature", "message": string, "appVersion"?, "platform"? }`.
  - `POST /waitlist` – Joins the waitlist.
  - `GET /invite-codes/:code/verify` – Whether a code still has uses left.
  - `POST /invite-codes/:code/claim` – Uses a code once.
  - `GET /health` – Diagnostics.

## Local development

```bash
cd apps/api
rustup target add wasm32-unknown-unknown
bun install # once at repo root
wrangler dev --local --persist-to=./.wrangler/state
```

`SLACK_WEBHOOK_URL` (optional, see `.dev.vars.example`) enables the feedback notification.

## Migrations

```bash
cd apps/api
wrangler d1 migrations apply APP_DB
```

To recreate a clean local database (removes `.wrangler/state` and reapplies migrations):

```bash
cd apps/api
bun run migrate:reset
# or run the script directly
bun scripts/reset-d1.ts
```

## Deployment

```bash
bun run apps/api deploy            # production deploy
bun run apps/api deploy:preview    # preview deploy
```

Deployment uses the same `worker-build` pipeline as other Rust Workers.
