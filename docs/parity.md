# Mailflare route parity

Inventory source: every `page.tsx` path under `/home/ubuntu/repos/mailflare/src/app`
(75 pages, paths only; route groups in parentheses are omitted from URL paths).

| Mailflare route | wasi-mailer route | status |
| --- | --- | --- |
| `/accounts/[id]/mailboxes` | `/accounts` | equivalent |
| `/accounts/[id]` | `/accounts` | equivalent |
| `/accounts/[id]/password` | `/accounts` | equivalent |
| `/accounts/[id]/permissions` | `/accounts` | equivalent |
| `/accounts` | `/accounts` | implemented |
| `/activity` | `/activity` | implemented |
| `/admin` | `/admin` | implemented |
| `/agent` | `/agent` | implemented |
| `/ai-usage` | `/ai-usage` | implemented |
| `/api-keys` | `/api-keys` | implemented |
| `/audit-logs` | `/audit-logs` | implemented |
| `/backups` | `/backups` | implemented |
| `/branding` | `/branding` | implemented |
| `/domains` | `/domains` | implemented |
| `/general` | `/general` | implemented |
| `/licenses` | — | intentionally-omitted: license/paywall feature is excluded under MIT |
| `/mailboxes/[id]` | `/mailboxes/:id` | implemented |
| `/mailboxes` | `/mailboxes` | implemented |
| `/routing` | `/routing` | implemented |
| `/spam-filter` | `/spam-filter` | implemented |
| `/webhooks` | `/webhooks` | implemented |
| `/forgot-password` | `/forgot-password` | implemented |
| `/login` | `/login` | implemented |
| `/onboarding` | `/onboarding` | implemented |
| `/register` | `/register` | implemented |
| `/reset-password` | `/reset-password` | implemented |
| `/setup/passkey` | `/settings/security` | equivalent |
| `/setup` | `/setup` | implemented |
| `/booking` | `/calendar?tab=booking` | equivalent |
| `/calendar` | `/calendar` | implemented |
| `/agent/calendar-review` | `/agent` | equivalent |
| `/agent/review/[id]` | `/agent` | equivalent |
| `/archived/[messageId]` | `/messages/:id` | equivalent |
| `/archived` | `/archived` | implemented |
| `/compose` | `/compose` | implemented |
| `/drafts/[messageId]` | `/messages/:id` | equivalent |
| `/drafts` | `/drafts` | implemented |
| `/folders/[folderId]/[messageId]` | `/folders/:slug/messages/:id` | equivalent |
| `/folders/[folderId]` | `/folders/:slug` | implemented |
| `/import-export` | `/settings/import` and `/settings/export` | equivalent |
| `/inbox/[messageId]` | `/messages/:id` | equivalent |
| `/inbox` | `/inbox` | implemented |
| `/rules` | `/settings/rules` | equivalent |
| `/scheduled/[messageId]` | `/messages/:id` | equivalent |
| `/scheduled` | `/scheduled` | implemented |
| `/sent/[messageId]` | `/messages/:id` | equivalent |
| `/sent` | `/sent` | implemented |
| `/snoozed/[messageId]` | `/messages/:id` | equivalent |
| `/snoozed` | `/snoozed` | implemented |
| `/spam/[messageId]` | `/messages/:id` | equivalent |
| `/spam` | `/spam` | implemented |
| `/starred/[messageId]` | `/messages/:id` | equivalent |
| `/starred` | `/starred` | implemented |
| `/trash/[messageId]` | `/messages/:id` | equivalent |
| `/trash` | `/trash` | implemented |
| `/drive` | `/drive` | implemented |
| `/settings/account` | `/settings/account` | implemented |
| `/settings/api-keys` | `/settings/api-keys` | implemented |
| `/settings/app-passwords` | `/settings/app-passwords` | implemented |
| `/settings/auto-reply` | `/settings/inbox` | equivalent |
| `/settings/export` | `/settings/export` | implemented |
| `/settings/import-export` | `/settings/import` and `/settings/export` | equivalent |
| `/settings/import` | `/settings/import` | implemented |
| `/settings/inbox` | `/settings/inbox` | implemented |
| `/settings/mailboxes/[id]` | `/settings/mailboxes/:id` | implemented |
| `/settings/mailboxes` | `/settings/mailboxes` | implemented |
| `/settings` | `/settings` | equivalent |
| `/settings/rules` | `/settings/rules` | implemented |
| `/settings/security` | `/settings/security` | implemented |
| `/book/[userId]/[eventId]` | `/book/:user_slug/:event_slug` | equivalent |
| `/book/[userId]` | `/calendar?tab=booking` | equivalent |
| `/c/[username]/[slug]` | `/book/:user_slug/:event_slug` | equivalent |
| `/c/[username]` | `/contacts` | equivalent |
| `/d/[token]` | `/s/:token` | equivalent |
| `/` | `/inbox` | implemented |

## Summary

- Implemented: 47
- Equivalent: 27
- Intentionally omitted: 1 (license/paywall route; MIT)

The page families that take a message, folder, account, mailbox, user, event, or
share identifier are represented by the wasi-mailer parameterized route shown above.
Public booking and share pages are intentionally unauthenticated; all other
workspace and admin pages require a session, with admin pages restricted to admins.
