use std::{sync::Arc, time::Duration};

use argon2::{
    Algorithm, Argon2, Params, Version,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use secrecy::{ExposeSecret, SecretString};
use tokio::sync::Semaphore;

use crate::AuthError;

const MIN_CHARS: usize = 12;
const MAX_CHARS: usize = 128;
const MEMORY_KIB: u32 = 19 * 1024;
const ITERATIONS: u32 = 2;

/// Argon2id away from the async threads. The number of parallel hashes is
/// limited, because each takes 19 MiB: a flood of sign-ins waits in line
/// instead of exhausting memory.
pub(crate) struct Hasher {
    argon2: Argon2<'static>,
    slots: Arc<Semaphore>,
    /// Hash of a random password, verified when an address is unknown so that
    /// the answer takes equally long.
    decoy: String,
}

pub(crate) struct Verified {
    pub correct: bool,
    /// The stored hash uses older parameters.
    pub outdated: bool,
}

fn hash(argon2: &Argon2<'_>, password: &str) -> Result<String, AuthError> {
    argon2
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|_| AuthError::Internal("cannot hash a password"))
}

impl Hasher {
    pub fn new() -> Result<Self, AuthError> {
        let params = Params::new(MEMORY_KIB, ITERATIONS, 1, None)
            .map_err(|_| AuthError::Internal("Argon2 parameters"))?;
        let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let slots = std::thread::available_parallelism().map_or(2, |n| n.get());
        let decoy = resellermail_crypto::OpaqueToken::generate()?.token;
        Ok(Self {
            decoy: hash(&argon2, decoy.expose_secret())?,
            argon2,
            slots: Arc::new(Semaphore::new(slots)),
        })
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Argon2<'static>) -> T + Send + 'static,
    ) -> Result<T, AuthError> {
        let slot = tokio::time::timeout(
            Duration::from_secs(10),
            Arc::clone(&self.slots).acquire_owned(),
        )
        .await
        .map_err(|_| AuthError::Busy)?
        .map_err(|_| AuthError::Busy)?;
        let argon2 = self.argon2.clone();
        tokio::task::spawn_blocking(move || {
            // Moved in, so the slot stays taken if the caller goes away.
            let _slot = slot;
            work(&argon2)
        })
        .await
        .map_err(|_| AuthError::Internal("password task failed"))
    }

    pub async fn hash(&self, password: &SecretString) -> Result<String, AuthError> {
        let password = password.clone();
        self.run(move |argon2| hash(argon2, password.expose_secret()))
            .await?
    }

    /// `None` stands for a user that does not exist or has no password.
    pub async fn verify(
        &self,
        password: &SecretString,
        stored: Option<&str>,
    ) -> Result<Verified, AuthError> {
        let exists = stored.is_some();
        let stored = stored.unwrap_or(&self.decoy).to_owned();
        let password = password.clone();
        self.run(move |argon2| {
            // Longer passwords cannot have been set; hashing them is a waste.
            let password = password.expose_secret();
            let password = if password.chars().count() > MAX_CHARS {
                ""
            } else {
                password
            };
            let parsed = PasswordHash::new(&stored)
                .map_err(|_| AuthError::Internal("malformed password hash"))?;
            let correct = argon2.verify_password(password.as_bytes(), &parsed).is_ok();
            let current = [("m", MEMORY_KIB), ("t", ITERATIONS), ("p", 1)]
                .iter()
                .all(|(name, value)| parsed.params.get_decimal(*name) == Some(*value));
            Ok(Verified {
                correct: exists && correct,
                outdated: !current,
            })
        })
        .await?
    }

    /// Checks a new password. `context` holds words that make it guessable,
    /// such as the user's own address.
    pub async fn check_policy(
        &self,
        password: &SecretString,
        context: Vec<String>,
    ) -> Result<(), AuthError> {
        let chars = password.expose_secret().chars().count();
        if chars < MIN_CHARS {
            return Err(AuthError::WeakPassword("Use at least 12 characters."));
        }
        if chars > MAX_CHARS {
            return Err(AuthError::WeakPassword("Use at most 128 characters."));
        }
        let password = password.clone();
        let strong = self
            .run(move |_| {
                let words: Vec<&str> = context
                    .iter()
                    .flat_map(|text| {
                        std::iter::once(text.as_str()).chain(text.split(['@', '.', ' ']))
                    })
                    .filter(|word| word.len() > 2)
                    .chain(["resellermail"])
                    .collect();
                zxcvbn::zxcvbn(password.expose_secret(), &words).score() >= zxcvbn::Score::Three
            })
            .await?;
        if strong {
            Ok(())
        } else {
            Err(AuthError::WeakPassword(
                "This password is easy to guess. Use several unrelated words or a password manager.",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(text: &str) -> SecretString {
        SecretString::from(text)
    }

    #[tokio::test]
    async fn verifies_and_recognizes_old_parameters() {
        let hasher = Hasher::new().unwrap();
        let stored = hasher.hash(&secret("orbit-lantern-77")).await.unwrap();
        assert!(stored.starts_with("$argon2id$"));
        let ok = hasher
            .verify(&secret("orbit-lantern-77"), Some(&stored))
            .await
            .unwrap();
        assert!(ok.correct && !ok.outdated);
        let wrong = hasher
            .verify(&secret("orbit-lantern-78"), Some(&stored))
            .await
            .unwrap();
        assert!(!wrong.correct);

        let weak = Argon2::new(
            Algorithm::Argon2id,
            Version::V0x13,
            Params::new(8 * 1024, 1, 1, None).unwrap(),
        );
        let old = hash(&weak, "orbit-lantern-77").unwrap();
        let result = hasher
            .verify(&secret("orbit-lantern-77"), Some(&old))
            .await
            .unwrap();
        assert!(result.correct && result.outdated);
    }

    #[tokio::test]
    async fn never_accepts_a_password_for_a_missing_user() {
        let hasher = Hasher::new().unwrap();
        assert!(!hasher.verify(&secret(""), None).await.unwrap().correct);
    }

    #[tokio::test]
    async fn policy() {
        let hasher = Hasher::new().unwrap();
        let check = async |text: &str| {
            hasher
                .check_policy(&secret(text), vec!["ann.lee@example.com".into()])
                .await
                .is_ok()
        };
        assert!(check("orbit-lantern-violet").await);
        assert!(!check("short-Pw1").await);
        assert!(!check("password1234").await);
        assert!(!check("aaaaaaaaaaaaaaaa").await);
        assert!(!check("ann.lee@example.com").await);
        assert!(!check(&"orbit-lantern-".repeat(10)).await);
    }
}
