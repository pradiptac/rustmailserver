use resellermail_crypto::{is_hmac_sha256, sha256};
use secrecy::{ExposeSecret, SecretString};
use serde_json::Value;
use uuid::Uuid;

use crate::Payments;

pub struct WebhookSecrets {
    pub current: SecretString,
    /// Still signs repetitions of what was sent before a rotation.
    pub previous: Option<SecretString>,
}

/// Why a notification was not taken.
#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    #[error("online payment is not set up")]
    Off,
    #[error("the signature is wrong")]
    Forged,
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
}

impl WebhookSecrets {
    fn signed(&self, body: &[u8], signature: &str) -> bool {
        // An empty secret would accept what anybody can sign.
        [Some(&self.current), self.previous.as_ref()]
            .into_iter()
            .flatten()
            .filter(|secret| !secret.expose_secret().is_empty())
            .any(|secret| is_hmac_sha256(secret, body, signature))
    }
}

impl Payments {
    /// Stores a notification for the worker. `body` as it came over the network.
    pub async fn receive(&self, body: &[u8], signature: Option<&str>) -> Result<(), Refusal> {
        let secrets = self.secrets.as_ref().ok_or(Refusal::Off)?;
        if !signature.is_some_and(|signature| secrets.signed(body, signature)) {
            return Err(Refusal::Forged);
        }
        // An error would make the provider repeat it for a day and then switch
        // all notifications off.
        let Ok(mut content) = serde_json::from_slice::<Value>(body) else {
            tracing::error!("a signed payment notification is not JSON");
            return Ok(());
        };
        storable(&mut content);
        let event: String = content["event"]
            .as_str()
            .unwrap_or("unknown")
            .chars()
            .take(100)
            .collect();
        // The ID of the event comes in a header that is not signed. What is
        // signed identifies itself.
        let id: String = sha256(body).iter().map(|b| format!("{b:02x}")).collect();
        let mut tx = self.auth.db().begin_system().await?;
        // One that was given up starts anew, as if it came for the first time.
        sqlx::query!(
            "INSERT INTO billing.payment_webhooks AS known (id, provider, event_id, event, body)
             VALUES ($1, 'razorpay', $2, $3, $4)
             ON CONFLICT (provider, event_id) DO UPDATE
             SET body = excluded.body, received_at = now(), processed_at = NULL,
                 next_run_at = now(), leased_until = NULL, failures = 0, last_error = NULL
             WHERE known.processed_at IS NOT NULL AND known.last_error IS NOT NULL",
            Uuid::now_v7(),
            id,
            event,
            content
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

/// PostgreSQL cannot store a NUL character, and whoever pays writes some of the
/// text.
fn storable(value: &mut Value) {
    match value {
        Value::String(text) if text.contains('\0') => *text = text.replace('\0', ""),
        Value::Array(items) => items.iter_mut().for_each(storable),
        Value::Object(fields) => {
            let nul = fields.keys().any(|name| name.contains('\0'));
            if nul {
                fields.retain(|name, _| !name.contains('\0'));
            }
            fields.values_mut().for_each(storable);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_secret_accepts_nothing() {
        // HMAC-SHA256 of nothing with an empty key.
        let known = "b613679a0814d9ec772f95d778c35fc5ff1697c493715653c6c712144292c5ad";
        assert!(is_hmac_sha256(&"".into(), b"", known));
        let secrets = WebhookSecrets {
            current: "".into(),
            previous: Some("".into()),
        };
        assert!(!secrets.signed(b"", known));
    }

    #[test]
    fn removes_what_the_database_refuses() {
        let mut value = serde_json::json!({"a": ["x\0y", {"b\0": 1, "c": "\0"}], "d": 1});
        storable(&mut value);
        assert_eq!(value, serde_json::json!({"a": ["xy", {"c": ""}], "d": 1}));
    }

    fn json() -> impl proptest::strategy::Strategy<Value = Value> {
        use proptest::prelude::*;
        let text = || "[\\x00-\\x03a-c\"é]{0,5}";
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::from),
            any::<i64>().prop_map(Value::from),
            any::<f64>().prop_map(Value::from),
            text().prop_map(Value::from),
        ];
        leaf.prop_recursive(4, 40, 5, move |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..5).prop_map(Value::from),
                prop::collection::btree_map(text(), inner, 0..5)
                    .prop_map(|fields| Value::Object(fields.into_iter().collect())),
            ]
        })
    }

    proptest::proptest! {
        #[test]
        fn the_database_can_store_every_notification(mut content in json()) {
            let before = content.clone();
            storable(&mut content);
            let text = content.to_string();
            assert!(!text.contains("\\u0000"), "{text}");
            if !before.to_string().contains("\\u0000") {
                assert_eq!(content, before);
            }
        }

        #[test]
        fn a_signature_is_for_one_body_only(body in "\\PC{0,60}", other in "\\PC{0,60}", signature in "\\PC{0,70}|[0-9a-f]{64}") {
            let secrets = WebhookSecrets { current: "secret".into(), previous: None };
            assert!(!secrets.signed(body.as_bytes(), &signature));
            let key = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, b"secret");
            let right: String = aws_lc_rs::hmac::sign(&key, body.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect();
            assert!(secrets.signed(body.as_bytes(), &right));
            assert_eq!(secrets.signed(other.as_bytes(), &right), other == body);
        }
    }
}
