//! Encryption of small secrets at rest, random tokens and token hashes.

use aws_lc_rs::{
    aead::{AES_256_GCM, Aad, Nonce, RandomizedNonceKey},
    digest, rand,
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
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { keys })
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
