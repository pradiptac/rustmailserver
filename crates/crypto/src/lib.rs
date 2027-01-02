//! Encryption of small secrets at rest, random tokens and token hashes.

use std::fmt::Write as _;

use aws_lc_rs::{
    aead::{AES_256_GCM, Aad, Nonce, RandomizedNonceKey},
    constant_time, digest, hmac, rand,
};
use base64::{Engine, engine::general_purpose::STANDARD, engine::general_purpose::URL_SAFE_NO_PAD};
use secrecy::{ExposeSecret, SecretString};

const NONCE_LEN: usize = 12;

#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    #[error("invalid encryption keys: {0}")]
    InvalidKeys(&'static str),
    #[error("cannot decrypt: unknown key, wrong context or damaged data")]
    Open,
    #[error("the operating system refused random numbers or encryption failed")]
    Seal,
}

/// Encrypts with the first key and decrypts with any, so keys can be rotated.
///
/// Format: length of the key ID, key ID, nonce, ciphertext with tag. The
/// context (for example the row the value belongs to) is authenticated, so a
/// value copied to another row does not decrypt.
pub struct Sealer {
    keys: Vec<(String, RandomizedNonceKey)>,
}

impl Sealer {
    /// Parses `id:base64,id:base64`; each key is 32 bytes.
    pub fn new(keys: &SecretString) -> Result<Self, CryptoError> {
        let keys = keys
            .expose_secret()
            .split(',')
            .map(|entry| {
                let (id, key) = entry
                    .trim()
                    .split_once(':')
                    .ok_or(CryptoError::InvalidKeys("expected id:base64"))?;
                if id.is_empty() || id.len() > 32 {
                    return Err(CryptoError::InvalidKeys("key ID must have 1 to 32 bytes"));
                }
                let key = STANDARD
                    .decode(key)
                    .map_err(|_| CryptoError::InvalidKeys("not base64"))?;
                let key = RandomizedNonceKey::new(&AES_256_GCM, &key)
                    .map_err(|_| CryptoError::InvalidKeys("a key must have 32 bytes"))?;
                Ok((id.to_owned(), key))
            })
            .collect::<Result<Vec<(String, _)>, _>>()?;
        // Only the first of them would be tried.
        if (1..keys.len()).any(|i| keys[..i].iter().any(|(id, _)| *id == keys[i].0)) {
            return Err(CryptoError::InvalidKeys("two keys have the same ID"));
        }
        Ok(Self { keys })
    }

    /// How everything begins that these keys can open, the newest first. So a query can
    /// tell what is sealed with which key. None is the beginning of another.
    pub fn marks(&self) -> Vec<Vec<u8>> {
        let marks = self.keys.iter().map(|(id, _)| {
            let length = u8::try_from(id.len()).unwrap_or_default();
            [&[length], id.as_bytes()].concat()
        });
        marks.collect()
    }

    pub fn has_key(&self, id: &str) -> bool {
        self.keys.iter().any(|(known, _)| known == id)
    }

    pub fn seal(&self, context: &str, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let (id, key) = self.keys.first().ok_or(CryptoError::Seal)?;
        let mut data = plaintext.to_vec();
        let nonce = key
            .seal_in_place_append_tag(Aad::from(context), &mut data)
            .map_err(|_| CryptoError::Seal)?;
        let mut sealed = vec![u8::try_from(id.len()).map_err(|_| CryptoError::Seal)?];
        sealed.extend_from_slice(id.as_bytes());
        sealed.extend_from_slice(nonce.as_ref());
        sealed.append(&mut data);
        Ok(sealed)
    }

    pub fn open(&self, context: &str, sealed: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let (&id_len, rest) = sealed.split_first().ok_or(CryptoError::Open)?;
        let (id, rest) = rest
            .split_at_checked(usize::from(id_len))
            .ok_or(CryptoError::Open)?;
        let (nonce, data) = rest.split_at_checked(NONCE_LEN).ok_or(CryptoError::Open)?;
        let (_, key) = self
            .keys
            .iter()
            .find(|(known, _)| known.as_bytes() == id)
            .ok_or(CryptoError::Open)?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| CryptoError::Open)?;
        let mut data = data.to_vec();
        let plaintext = key
            .open_in_place(nonce, Aad::from(context), &mut data)
            .map_err(|_| CryptoError::Open)?;
        Ok(plaintext.to_vec())
    }
}

/// The ID of the key with which something was sealed.
pub fn key_id(sealed: &[u8]) -> Option<&str> {
    let (&length, rest) = sealed.split_first()?;
    std::str::from_utf8(rest.get(..usize::from(length))?).ok()
}

pub fn random_bytes<const N: usize>() -> Result<[u8; N], CryptoError> {
    let mut bytes = [0; N];
    rand::fill(&mut bytes).map_err(|_| CryptoError::Seal)?;
    Ok(bytes)
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hash = [0; 32];
    hash.copy_from_slice(digest::digest(&digest::SHA256, data).as_ref());
    hash
}

/// Whether `signature` is the HMAC-SHA256 of `message` in hexadecimal. Takes the
/// same time wherever the first difference is.
pub fn is_hmac_sha256(key: &SecretString, message: &[u8], signature: &str) -> bool {
    let Some(tag) = from_hex(signature) else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, key.expose_secret().as_bytes());
    hmac::verify(&key, message, &tag).is_ok()
}

/// The same with a `signature` in base64.
pub fn is_hmac_sha256_base64(key: &SecretString, message: &[u8], signature: &str) -> bool {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key.expose_secret().as_bytes());
    STANDARD
        .decode(signature)
        .is_ok_and(|tag| hmac::verify(&key, message, &tag).is_ok())
}

/// The HMAC-SHA256 of `message` in hexadecimal, for somebody else to check.
pub fn hmac_sha256(key: &SecretString, message: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key.expose_secret().as_bytes());
    hmac::sign(&key, message)
        .as_ref()
        .iter()
        .fold(String::with_capacity(64), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

/// Whether somebody named the right secret. The time it takes says nothing about the
/// secret, not even its length.
pub fn is_secret(secret: &SecretString, named: &str) -> bool {
    let hashes = [secret.expose_secret(), named].map(|text| sha256(text.as_bytes()));
    constant_time::verify_slices_are_equal(&hashes[0], &hashes[1]).is_ok()
}

fn from_hex(text: &str) -> Option<[u8; 32]> {
    let (pairs, []) = text.as_bytes().as_chunks::<2>() else {
        return None;
    };
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let mut bytes = [0; 32];
    if pairs.len() != bytes.len() {
        return None;
    }
    for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
        *byte = u8::try_from(digit(*high)? * 16 + digit(*low)?).ok()?;
    }
    Some(bytes)
}

/// A random 256-bit token for links and cookies. Only the hash is stored; with
/// that much entropy a plain SHA-256 is enough.
pub struct OpaqueToken {
    pub token: SecretString,
    pub hash: [u8; 32],
}

impl OpaqueToken {
    pub fn generate() -> Result<Self, CryptoError> {
        let token = URL_SAFE_NO_PAD.encode(random_bytes::<32>()?);
        Ok(Self {
            hash: sha256(token.as_bytes()),
            token: token.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealer(keys: &str) -> Sealer {
        Sealer::new(&SecretString::from(keys)).unwrap()
    }
    fn key(id: &str, byte: u8) -> String {
        format!("{id}:{}", STANDARD.encode([byte; 32]))
    }

    #[test]
    fn decrypts_after_a_key_rotation() {
        let sealed = sealer(&key("a", 1)).seal("user:1", b"secret").unwrap();
        let rotated = sealer(&format!("{},{}", key("b", 2), key("a", 1)));
        assert_eq!(rotated.open("user:1", &sealed).unwrap(), b"secret");
        assert!(sealer(&key("b", 2)).open("user:1", &sealed).is_err());
    }

    #[test]
    fn refuses_another_context_and_damaged_data() {
        let sealer = sealer(&key("a", 1));
        let mut sealed = sealer.seal("user:1", b"secret").unwrap();
        assert!(sealer.open("user:2", &sealed).is_err());
        assert!(sealer.open("user:1", &sealed[..10]).is_err());
        assert!(sealer.open("user:1", &[]).is_err());
        *sealed.last_mut().unwrap() ^= 1;
        assert!(sealer.open("user:1", &sealed).is_err());
    }

    #[test]
    fn refuses_invalid_keys() {
        for keys in ["", "a", "a:!!", "a:c2hvcnQ=", ":AAAA"] {
            assert!(Sealer::new(&SecretString::from(keys)).is_err(), "{keys}");
        }
        // What the second one has sealed could not be opened any more.
        let twice = format!("{},{}", key("a", 1), key("a", 2));
        assert!(Sealer::new(&SecretString::from(twice)).is_err());
    }

    #[test]
    fn a_mark_shows_the_key() {
        let old = sealer(&key("a", 1));
        let both = sealer(&format!("{},{}", key("ab", 2), key("a", 1)));
        let marks = both.marks();
        assert_eq!(marks.len(), 2);
        assert!(both.seal("x", b"secret").unwrap().starts_with(&marks[0]));
        assert_eq!(key_id(&old.seal("x", b"secret").unwrap()), Some("a"));
        assert_eq!(key_id(&[]), None);
        assert_eq!(key_id(&[9, b'a']), None);
        let sealed = old.seal("x", b"secret").unwrap();
        assert!(sealed.starts_with(&marks[1]) && !sealed.starts_with(&marks[0]));
    }

    /// Test case 2 of RFC 4231.
    #[test]
    fn checks_message_authentication_codes() {
        let key = SecretString::from("Jefe");
        let message = b"what do ya want for nothing?";
        let right = "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843";
        assert!(is_hmac_sha256(&key, message, right));
        assert_eq!(hmac_sha256(&key, message), right);
        assert!(!is_hmac_sha256(&"other".into(), message, right));
        assert!(!is_hmac_sha256(&key, b"what do ya want for nothing", right));
        for wrong in [
            "",
            "5bdc",
            &right[..62],
            &format!("{right}00"),
            &right.replace('5', "6"),
            &right.replace('5', "+"),
            &"é".repeat(32),
        ] {
            assert!(!is_hmac_sha256(&key, message, wrong), "{wrong}");
        }
    }

    #[test]
    fn checks_signatures_in_base64() {
        let key = SecretString::from("Jefe");
        let message = b"what do ya want for nothing?";
        let right = "W9zBRr9gdU5qBCQmCJV1x1oAPwidJzmDnexYuWTsOEM=";
        assert!(is_hmac_sha256_base64(&key, message, right));
        assert!(!is_hmac_sha256_base64(&"other".into(), message, right));
        assert!(!is_hmac_sha256_base64(&key, b"what", right));
        for wrong in ["", "W9zB", &right[..43], &right.to_lowercase(), "é"] {
            assert!(!is_hmac_sha256_base64(&key, message, wrong), "{wrong}");
        }
    }

    #[test]
    fn compares_secrets() {
        let secret = SecretString::from("right");
        assert!(is_secret(&secret, "right"));
        for wrong in ["", "righ", "right ", "Right"] {
            assert!(!is_secret(&secret, wrong), "{wrong}");
        }
    }

    #[test]
    fn tokens_are_unique_and_hash_to_the_stored_value() {
        let (a, b) = (
            OpaqueToken::generate().unwrap(),
            OpaqueToken::generate().unwrap(),
        );
        assert_ne!(a.hash, b.hash);
        assert_eq!(sha256(a.token.expose_secret().as_bytes()), a.hash);
    }
}
