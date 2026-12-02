//! `mail-gol` — Clean-room pure-Rust WebAssembly webmail server built on `gol`.

pub mod access;
pub mod repo;
pub mod routes;
pub mod sanitize;
pub mod schema;
pub mod seed;
pub mod views;

#[cfg(feature = "workers")]
pub mod worker;

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use crate::access::MailboxPermission;
    use crate::sanitize::sanitize_email_html;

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
    }
}
