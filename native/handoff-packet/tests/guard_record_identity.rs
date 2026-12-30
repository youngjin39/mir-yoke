//! Guard record identity: synthetic UUID texts and UIDs only; no test reads the real source.
#[path = "../src/digest.rs"]
mod digest;
#[path = "../src/guard_record_identity.rs"]
mod guard_record_identity;

use guard_record_identity::{
    GuardIdentity, account_token, host_identity, host_token, identity_with, machine_id_text,
};
use std::time::Duration;

const VECTOR_UUID: &str = "00000000-0000-4000-8000-000000000000";
// Pinned across repositories: the control-plane mirror asserts the same literal for the same UUID.
const VECTOR_TOKEN: &str = "host-5635b4f9de471ea4c5515dd199f230fc1a58921b635e4077299c56b7855a5563";
const OTHER_UUID: &str = "0123abcd-4567-4890-a123-456789abcdef";

/// The `Token` rule of `src/guard_supply_state.rs`, restated.
fn token_rule(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn source(text: &str) -> impl FnOnce() -> Option<String> {
    let text = text.to_string();
    move || Some(text)
}

#[test]
fn guard_host_token_matches_cross_repo_vector() {
    assert_eq!(host_token(VECTOR_UUID).as_deref(), Some(VECTOR_TOKEN));
    assert_eq!(
        host_token(&VECTOR_UUID.to_ascii_uppercase()).as_deref(),
        Some(VECTOR_TOKEN)
    );
    println!("vector {VECTOR_UUID} -> {VECTOR_TOKEN}");
}

#[test]
fn guard_host_token_is_case_insensitive_on_input() {
    let lower = host_token(OTHER_UUID).unwrap();
    assert_eq!(
        host_token(&OTHER_UUID.to_ascii_uppercase()).as_deref(),
        Some(lower.as_str())
    );
    assert_eq!(
        host_token("0123ABCD-4567-4890-a123-456789ABCDEF").as_deref(),
        Some(lower.as_str())
    );
    assert_ne!(Some(lower), host_token(VECTOR_UUID));
}

#[test]
fn guard_host_token_never_contains_uuid() {
    for uuid in [VECTOR_UUID, OTHER_UUID] {
        for input in [uuid.to_string(), uuid.to_ascii_uppercase()] {
            let token = host_token(&input).unwrap().to_ascii_lowercase();
            let run = uuid.replace('-', "");
            assert!(!token.contains(uuid), "{token}");
            assert!(!token.contains(&run), "{token}");
            assert!(token.starts_with("host-"), "{token}");
            assert_eq!(token.len(), 5 + 64, "{token}");
        }
    }
}

#[test]
fn guard_host_token_rejects_non_uuid_text() {
    assert!(host_token(OTHER_UUID).is_some());
    for text in [
        "",
        "not-a-uuid",
        "0123abcd45674890a123456789abcdef",
        "0123abcd-4567-4890-a123-456789abcdeg",
        "0123abcd-4567-4890-a123-456789abcdef\n",
        " 0123abcd-4567-4890-a123-456789abcdef",
        "{0123abcd-4567-4890-a123-456789abcd}",
        "0123abcd4-567-4890-a123-456789abcdef",
        "0123abcd-4567-4890-a123-456789abcde\u{e9}",
        "0123abcd-4567-4890-a123+456789abcdef",
        "0123abcd-4567-4890-a123-456789abcdef0",
    ] {
        assert_eq!(host_token(text), None, "{text:?}");
    }
}

#[test]
fn guard_account_token_uses_hyphen() {
    assert_eq!(account_token(501), "uid-501");
    assert_eq!(account_token(0), "uid-0");
    assert!(!account_token(501).contains(':'));
}

#[test]
fn guard_identity_refuses_mismatched_uids() {
    assert_eq!(
        identity_with(source(VECTOR_UUID), 4242, 4242),
        Some(GuardIdentity {
            host_id: VECTOR_TOKEN.to_string(),
            account_id: "uid-4242".to_string(),
        })
    );
    assert_eq!(identity_with(source(VECTOR_UUID), 4242, 0), None);
    assert_eq!(identity_with(source(VECTOR_UUID), 0, 4242), None);
}

#[test]
fn guard_identity_none_when_source_fails() {
    assert!(identity_with(source(OTHER_UUID), 4242, 4242).is_some());
    assert_eq!(identity_with(|| None, 4242, 4242), None);
    assert_eq!(identity_with(source("not-a-uuid"), 4242, 4242), None);
}

#[test]
fn guard_tokens_satisfy_token_rule() {
    for uuid in [
        VECTOR_UUID,
        OTHER_UUID,
        "FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF",
    ] {
        let token = host_token(uuid).unwrap();
        assert!(token_rule(&token), "{token}");
    }
    for uid in [0, 501, u32::MAX] {
        let token = account_token(uid);
        assert!(token_rule(&token), "{token}");
    }
}

#[test]
fn guard_machine_id_becomes_the_same_token_form() {
    let id = "0123abcd45674890a123456789abcdef";
    let text = machine_id_text(&format!("{id}\n")).unwrap();
    assert_eq!(text, OTHER_UUID);
    assert_eq!(machine_id_text(id), Some(text));
    for line in [
        "",
        "\n",
        "uninitialized\n",
        "00000000000000000000000000000000\n",
        "0123ABCD45674890A123456789ABCDEF\n",
        "0123abcd45674890a123456789abcdef\n\n",
        "0123abcd45674890a123456789abcde\n",
        "0123abcd45674890a123456789abcdeg\n",
        "0123abcd45674890a123456789abcd\u{e9}\n",
    ] {
        assert_eq!(machine_id_text(line), None, "{line:?}");
    }
}

/// The one test that reads the real source: a wrong path would leave Linux without any record. It
/// compares, and prints nothing of the machine.
#[cfg(target_os = "linux")]
#[test]
fn guard_host_of_linux_is_the_machine_id_of_the_system() {
    let place = ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .into_iter()
        .find_map(|path| machine_id_text(&std::fs::read_to_string(path).ok()?));
    let host = host_identity(Duration::from_secs(1)).map(|found| found.host_id);
    assert!(host == place.and_then(|text| host_token(&text)));
}

/// Only a zero wait is used here: any other wait would read the real device identifier.
#[test]
fn guard_host_identity_none_for_zero_wait() {
    assert!(host_identity(Duration::ZERO).is_none());
}
