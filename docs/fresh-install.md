# Fresh install

WASI Mailer starts with an empty database. The first-run wizard prepares the
system, creates the primary administrator, and optionally creates the first
domain and mailbox. Demo accounts are never created unless you explicitly opt
in.

## Native install

Build and prepare the database, then start the server:

```sh
cargo build --release
export WASI_MAILER_DATA_DIR="$HOME/.local/share/wasi-mailer"
./target/release/wasi-mailer-server migrate
./target/release/wasi-mailer-server serve
```

Open <http://127.0.0.1:8787/setup>. If migrations are pending, choose
**Prepare database**. Create the administrator, then add a domain and mailbox
or skip that step and configure them later in Admin → Domains.

Set `WASI_MAILER_APP_SECRET` to a strong, private value before exposing the
server outside a trusted local environment.

## Cloudflare Workers

Configure the Cloudflare resources and deploy the Worker as described in
[Cloudflare Workers deployment](cloudflare-deploy.md). Then open your Worker
URL followed by `/setup`:

```sh
npx wrangler deploy
```

The first request does not apply migrations; choose **Prepare database** in the
wizard to initialize D1 before creating the administrator. The prepare action
is available only while the users table is empty.

Set the `APP_SECRET` Wrangler secret before production use. On native installs,
the equivalent variable is `WASI_MAILER_APP_SECRET`. The wizard warns when
the secret is missing but does not block local setup.

## Optional demo data

The demo seeder creates the local Alice and Bob accounts and sample workspace
data. Their password is `demo-password-123`; these credentials are public and
must never be used on a public server.

Run it once against the selected native data directory:

```sh
WASI_MAILER_DATA_DIR="$HOME/.local/share/wasi-mailer" \
  ./target/release/wasi-mailer-server db:seed --demo
```

For local development only, `WASI_MAILER_DEMO_SEED=1` (or `true`) opts into
seeding when the server starts:

```sh
WASI_MAILER_DATA_DIR="$HOME/.local/share/wasi-mailer" \
WASI_MAILER_DEMO_SEED=1 \
  ./target/release/wasi-mailer-server serve
```

## Command reference

| Command | Effect |
| --- | --- |
| `wasi-mailer-server serve` | Start the native server. This is also the default when no command is supplied. |
| `wasi-mailer-server migrate` | Apply pending migrations. |
| `wasi-mailer-server migrate:status` | List migration versions, names, and UTC application times or pending state. |
| `wasi-mailer-server migrate:fresh --force` | Destructively drop and recreate database tables. Object storage is not changed. |
| `wasi-mailer-server migrate:fresh --force --seed` | Recreate tables and run registered default seeders (none are registered yet). |
| `wasi-mailer-server migrate:fresh --force --demo` | Recreate tables and load optional demo data. |
| `wasi-mailer-server db:seed` | Run registered default seeders (none are registered yet). |
| `wasi-mailer-server db:seed --demo` | Load demo accounts and sample data. |
| `wasi-mailer-server help` | Print command usage. |

`migrate:fresh` refuses to run without `--force` because it deletes all
database data. It intentionally leaves object storage untouched.
