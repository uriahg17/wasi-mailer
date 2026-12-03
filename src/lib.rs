//! WASI Mailer — Clean-room pure-Rust WebAssembly webmail server built on `wasi-forge`.

pub mod access;
pub mod admin;
/// AI provider adapters and agent response parsing.
pub mod agent;
pub mod api_v1;
pub mod audit;
pub mod aws;
pub mod aws_sigv4;
pub mod backup;
pub mod booking;
pub mod cloudflare_api;
pub mod cloudflare_send;
pub mod drive;
pub mod general;
#[cfg(all(not(target_arch = "wasm32"), feature = "serve"))]
pub mod imap;
pub mod import;
pub mod inbound;
pub mod jmap;
pub mod mfa;
pub mod outbound;
pub mod pim;
pub mod prefs;
pub mod providers;
pub mod push;
pub mod repo;
pub mod routes;
pub mod routing;
pub mod rules;
pub mod sanitize;
pub mod scheduler;
pub mod schema;
pub mod search;
pub mod secret_box;
pub mod seed;
#[cfg(all(not(target_arch = "wasm32"), feature = "serve"))]
pub mod smtp;
pub mod spam;
pub mod storage_s3;
pub mod threading;
pub mod trash;
pub mod views;
pub mod webhooks;

#[cfg(feature = "workers")]
#[allow(missing_docs)]
pub mod worker;

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use crate::access::MailboxPermission;
    use crate::sanitize::sanitize_email_html;
    use crate::threading::{build_references, normalize_subject};

    fn arb_permission() -> impl Strategy<Value = MailboxPermission> {
        prop_oneof![
            Just(MailboxPermission::ReadOnly),
            Just(MailboxPermission::SendOnBehalf),
            Just(MailboxPermission::SendAs),
            Just(MailboxPermission::FullAccess),
        ]
    }

    proptest! {
        #[test]
        fn permission_lattice_is_reflexive_and_transitive(
            a in arb_permission(),
            b in arb_permission(),
            c in arb_permission(),
        ) {
            prop_assert!(a.satisfies(a));
            if a.satisfies(b) && b.satisfies(c) {
                prop_assert!(a.satisfies(c));
            }
            if a.satisfies(b) && b.satisfies(a) {
                prop_assert_eq!(a, b);
            }
        }

        #[test]
        fn sanitizer_never_emits_script_or_javascript_uri(payload in ".*") {
            let html = format!("<p>{payload}</p><script>{payload}</script><a href=\"javascript:alert(1)\">x</a><img src=\"https://evil.test/p.gif\">");
            let clean = sanitize_email_html(&html, false);
            let lower = clean.to_ascii_lowercase();
            prop_assert!(!lower.contains("<script"));
            prop_assert!(!lower.contains("javascript:"));
            prop_assert!(!lower.contains("<img"));
        }

        #[test]
        fn normalize_subject_is_idempotent(subj in "[A-Za-z0-9 :\\-_]{0,64}") {
            let once = normalize_subject(&subj);
            let twice = normalize_subject(&once);
            prop_assert_eq!(once, twice);
        }

        #[test]
        fn build_references_deduplicates(id in "[a-z0-9]{1,12}") {
            let tok = format!("<{id}@example.test>");
            let built = build_references(Some(&tok), Some(&tok));
            prop_assert_eq!(built.as_deref(), Some(tok.as_str()));
        }
    }
}
