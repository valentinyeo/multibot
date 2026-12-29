use serde::{Deserialize, Serialize};
use std::fmt;

const MAX_SECRET_NAME_BYTES: usize = 64;
const MAX_OP_REF_BYTES: usize = 512;

/// One secret on its way to a host. Exactly one of `value` and `op_ref` is set.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretInput {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// A 1Password `op://vault/item/field` reference the host resolves itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_ref: Option<String>,
}

/// Requests are printed in logs and test failures, so the raw value never appears here.
impl fmt::Debug for SecretInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretInput")
            .field("name", &self.name)
            .field("value", &self.value.as_ref().map(|_| "<redacted>"))
            .field("op_ref", &self.op_ref)
            .finish()
    }
}

/// Where a host keeps one staged secret. Holds no secret value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedSecretRef {
    pub name: String,
    pub path: String,
    pub expires_at_ms: u64,
}

/// Secret names become part of a file name on the host.
pub fn is_valid_secret_name(name: &str) -> bool {
    (1..=MAX_SECRET_NAME_BYTES).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `op://vault/item/field` or `op://vault/item/section/field`. Names with spaces or other
/// characters have to be written as their 1Password id.
pub fn is_valid_op_ref(reference: &str) -> bool {
    reference.len() <= MAX_OP_REF_BYTES
        && reference.strip_prefix("op://").is_some_and(|path| {
            (3..=4).contains(&path.split('/').count())
                && path.split('/').all(|part| {
                    !part.is_empty()
                        && part
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClientRequest, ServerEvent, decode_line, encode_line};

    #[test]
    fn stage_secrets_wire_carries_values_but_debug_output_never_does() {
        let request = ClientRequest::StageSecrets {
            request_id: "r1".into(),
            secrets: vec![
                SecretInput {
                    name: "API_KEY".into(),
                    value: Some("plain-secret-value".into()),
                    op_ref: None,
                },
                SecretInput {
                    name: "DB".into(),
                    value: None,
                    op_ref: Some("op://vault/db/password".into()),
                },
            ],
        };
        let wire = encode_line(&request).unwrap();
        assert_eq!(
            wire.trim(),
            r#"{"op":"stage_secrets","request_id":"r1","secrets":[{"name":"API_KEY","value":"plain-secret-value"},{"name":"DB","op_ref":"op://vault/db/password"}]}"#
        );
        assert_eq!(decode_line::<ClientRequest>(&wire).unwrap(), request);
        let debug = format!("{request:?}");
        assert!(!debug.contains("plain-secret-value"), "{debug}");
        assert!(debug.contains("API_KEY"));
    }

    #[test]
    fn secrets_staged_roundtrips() {
        let event = ServerEvent::SecretsStaged {
            request_id: "r1".into(),
            references: vec![StagedSecretRef {
                name: "API_KEY".into(),
                path: "/home/u/.multibot/secrets/API_KEY-1.secret".into(),
                expires_at_ms: 9,
            }],
        };
        let wire = encode_line(&event).unwrap();
        assert_eq!(decode_line::<ServerEvent>(&wire).unwrap(), event);
    }

    #[test]
    fn names_and_op_references_reject_paths_and_shell_input() {
        for name in ["A", "api-key_2", "x".repeat(64).as_str()] {
            assert!(is_valid_secret_name(name), "{name}");
        }
        for name in [
            "",
            "../up",
            "a b",
            "a/b",
            "a.b",
            "ключ",
            "x".repeat(65).as_str(),
        ] {
            assert!(!is_valid_secret_name(name), "{name}");
        }
        for reference in ["op://vault/item/field", "op://v-1/i_2/section/f.3"] {
            assert!(is_valid_op_ref(reference), "{reference}");
        }
        for reference in [
            "op://vault/item",
            "op://vault//field",
            "op://a/b/c/d/e",
            "op://my vault/item/field",
            "op://vault/item/$(id)",
            "op://vault/item/a;b",
            "op://vault/item/a\nb",
            "https://vault/item/field",
        ] {
            assert!(!is_valid_op_ref(reference), "{reference}");
        }
    }
}
