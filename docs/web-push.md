# Web Push delivery

Mail-gol sends push payloads for every subscribed browser when a new inbound message arrives and when a calendar reminder becomes due; delivery does not depend on realtime socket state. The service worker suppresses the system notification while a mail-gol window is visible, relying on the in-app realtime/polling notification in that case. Backgrounded or closed tabs receive a system notification.

Installation VAPID key material is stored in `app_settings`; the private key is encrypted with the application's secret-box key. Subscription endpoints and auth secrets are encrypted at rest. Use a stable `APP_SECRET` so existing subscriptions and the VAPID key remain decryptable after restart or restore.
