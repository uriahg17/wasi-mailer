# Cloudflare Workers deployment

This repository's production Worker uses D1, R2, three Queues, the Email
binding, a per-user Durable Object, and a rate-limit binding. Replace the
placeholders in `wrangler.toml` with resources created in the intended
Cloudflare account before deployment. For first-time database setup and the
administrator/domain wizard, see [Fresh install](fresh-install.md).

## Create the resources

```sh
npx wrangler d1 create wasi-mailer-production
npx wrangler r2 bucket create wasi-mailer-production
npx wrangler queues create wasi-mailer-inbound
npx wrangler queues create wasi-mailer-inbound-dlq
npx wrangler queues create wasi-mailer-outbound
npx wrangler queues create wasi-mailer-outbound-dlq
npx wrangler queues create wasi-mailer-agent
npx wrangler queues create wasi-mailer-agent-dlq
```

Copy the D1 `database_id` into `wrangler.toml`. The D1 database name, R2
bucket name, and queue names must match the bindings there. The
`WASI_MAILER_RATE_LIMIT` namespace ID must be unique within the Cloudflare
account; update the clearly marked placeholder before deploying.
Keep `workers_dev` disabled for production and configure the intended route or
custom domain for this Worker in the target account before deployment.

The configured cron expressions run five-minute scheduled work and daily
retention/backup work at 03:00 UTC. The first Durable Object migration creates
the SQLite-backed `MailboxRealtime` class.

## Configure secrets

Set the application and relay secrets with Wrangler; never put credentials in
`[vars]` or commit them:

```sh
npx wrangler secret put APP_SECRET
npx wrangler secret put RELAY_SECRET
npx wrangler secret put CLOUDFLARE_API_TOKEN
```

`WASI_MAILER_STORAGE` defaults to `r2`. For an S3-compatible store, set it to `s3`
and add `S3_ENDPOINT`, `S3_REGION`, `S3_BUCKET`, `S3_ACCESS_KEY_ID`,
`S3_SECRET_ACCESS_KEY`, and `S3_PATH_STYLE` as secrets/vars as appropriate.
Cloudflare API credentials can be saved per domain through the admin UI; the
optional `CLOUDFLARE_API_TOKEN` secret is only a fallback.

## Build and dry-run validation

Build and validate without logging in or deploying:

```sh
cargo install worker-build
npx wrangler@latest deploy --dry-run --outdir /tmp/wrangler-dry
```

The dry run validates the Worker bundle and Wrangler configuration only. It
does not create resources or contact Cloudflare's control-plane API. Before a
real production deployment, use the correct Cloudflare account, populate all
resource IDs and secrets, apply the D1 migrations, then follow the project's
release procedure.
