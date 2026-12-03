# Web Push delivery

WASI Mailer sends push payloads for every subscribed browser when a new inbound message arrives and when a calendar reminder becomes due; delivery does not depend on realtime socket state. The service worker suppresses the system notification while a WASI Mailer window is visible, relying on the in-app realtime/polling notification in that case. Backgrounded or closed tabs receive a system notification.

Native SMTP, relay, Resend, and SES intake enqueue inbound jobs for the native consumer. Native and Workers processing use the same post-delivery hook to dispatch new-message push.

Installation VAPID key material is stored in `app_settings`; the private key is encrypted with the application's secret-box key. Subscription endpoints and auth secrets are encrypted at rest. Use a stable `APP_SECRET` so existing subscriptions and the VAPID key remain decryptable after restart or restore.

Set `WASI_MAILER_VAPID_SUBJECT` to a `mailto:` or HTTPS contact URI to override the VAPID contact. Otherwise the Web Push contact configured in **Admin → General** is used; when that is empty, WASI Mailer uses `mailto:postmaster@<APP_URL host>`. Subscription endpoints are restricted to HTTPS URLs on supported push-service hosts.
