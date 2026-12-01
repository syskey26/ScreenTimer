use aes_gcm::{
    aead::{Aead, Key, KeyInit, Nonce, Payload},
    Aes256Gcm,
};
use hkdf::Hkdf;
use sha2::Sha256;

use crate::model::group_fingerprint;

const ENVELOPE_VERSION: u8 = 1;
const FINGERPRINT_HEX_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = 1 + FINGERPRINT_HEX_LEN + NONCE_LEN;
const HKDF_SALT: &[u8] = b"ScreenTimer network key salt v1";
const HKDF_INFO: &[u8] = b"ScreenTimer AES-256-GCM key v1";

/// A reusable AES-256-GCM cipher for one six-digit group code.
///
/// The code itself is never stored here or put on the wire. Only the derived
/// key and the public discovery fingerprint are retained.
#[derive(Clone)]
pub struct GroupCipher {
    key: [u8; 32],
    fingerprint: String,
}

impl GroupCipher {
    pub fn new(group_code: &str) -> Result<Self, String> {
        if group_code.len() != 6 || !group_code.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err("group code must contain exactly six ASCII digits".into());
        }

        let hkdf = Hkdf::<Sha256>::new(Some(HKDF_SALT), group_code.as_bytes());
        let mut key = [0_u8; 32];
        hkdf.expand(HKDF_INFO, &mut key)
            .map_err(|_| "could not derive the group encryption key".to_string())?;

        Ok(Self {
            key,
            fingerprint: group_fingerprint(group_code),
        })
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Encodes `version || 32 ASCII hex fingerprint bytes || nonce || ciphertext+tag`.
    pub fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        let mut nonce_bytes = [0_u8; NONCE_LEN];
        getrandom::fill(&mut nonce_bytes)
            .map_err(|error| format!("could not generate an encryption nonce: {error}"))?;

        let key = Key::<Aes256Gcm>::try_from(self.key.as_slice())
            .map_err(|_| "invalid group key length".to_string())?;
        let cipher = Aes256Gcm::new(&key);
        let nonce = Nonce::<Aes256Gcm>::try_from(nonce_bytes.as_slice())
            .map_err(|_| "invalid encryption nonce length".to_string())?;
        let ciphertext = cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: self.fingerprint.as_bytes(),
                },
            )
            .map_err(|_| "could not encrypt the network message".to_string())?;

        let capacity = HEADER_LEN
            .checked_add(ciphertext.len())
            .ok_or_else(|| "encrypted message is too large".to_string())?;
        let mut envelope = Vec::new();
        envelope
            .try_reserve_exact(capacity)
            .map_err(|_| "could not allocate the encrypted message".to_string())?;
        envelope.push(ENVELOPE_VERSION);
        envelope.extend_from_slice(self.fingerprint.as_bytes());
        envelope.extend_from_slice(&nonce_bytes);
        envelope.extend_from_slice(&ciphertext);
        Ok(envelope)
    }

    pub fn decrypt(&self, envelope: &[u8]) -> Result<Vec<u8>, String> {
        if envelope.len() < HEADER_LEN + TAG_LEN {
            return Err("encrypted network envelope is truncated".into());
        }
        if envelope[0] != ENVELOPE_VERSION {
            return Err("unsupported network envelope version".into());
        }

        let fingerprint_end = 1 + FINGERPRINT_HEX_LEN;
        if envelope[1..fingerprint_end] != *self.fingerprint.as_bytes() {
            return Err("network envelope belongs to a different group".into());
        }

        let nonce_end = fingerprint_end + NONCE_LEN;
        let nonce_bytes: &[u8; NONCE_LEN] = envelope[fingerprint_end..nonce_end]
            .try_into()
            .map_err(|_| "encrypted network envelope has an invalid nonce".to_string())?;
        let key = Key::<Aes256Gcm>::try_from(self.key.as_slice())
            .map_err(|_| "invalid group key length".to_string())?;
        let cipher = Aes256Gcm::new(&key);
        let nonce = Nonce::<Aes256Gcm>::try_from(nonce_bytes.as_slice())
            .map_err(|_| "network envelope has an invalid nonce".to_string())?;
        cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: &envelope[nonce_end..],
                    aad: self.fingerprint.as_bytes(),
                },
            )
            .map_err(|_| "network envelope authentication failed".to_string())
    }
}

#[cfg(test)]
pub fn encrypt(group_code: &str, plaintext: &[u8]) -> Result<Vec<u8>, String> {
    GroupCipher::new(group_code)?.encrypt(plaintext)
}

#[cfg(test)]
pub fn decrypt(group_code: &str, envelope: &[u8]) -> Result<Vec<u8>, String> {
    GroupCipher::new(group_code)?.decrypt(envelope)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_group_code_round_trips_and_uses_fresh_nonces() {
        let plaintext = br#"{"presence":"encrypted","snapshot":[1,2,3]}"#;
        let first = encrypt("123456", plaintext).expect("encrypt first message");
        let second = encrypt("123456", plaintext).expect("encrypt second message");

        assert_eq!(decrypt("123456", &first).expect("decrypt"), plaintext);
        assert_eq!(decrypt("123456", &second).expect("decrypt"), plaintext);
        assert_ne!(first, second);
        assert_eq!(first[0], ENVELOPE_VERSION);
        assert_eq!(&first[1..33], group_fingerprint("123456").as_bytes());
        assert!(!first.windows(6).any(|window| window == b"123456"));
    }

    #[test]
    fn wrong_group_and_every_authenticated_field_are_rejected() {
        let envelope = encrypt("123456", b"private group data").expect("encrypt");
        assert!(decrypt("654321", &envelope).is_err());

        let mut wrong_fingerprint = envelope.clone();
        wrong_fingerprint[1..33].copy_from_slice(group_fingerprint("654321").as_bytes());
        assert!(decrypt("123456", &wrong_fingerprint).is_err());
        assert!(decrypt("654321", &wrong_fingerprint).is_err());

        for index in [0, 1, 20, 33, 44, 45, envelope.len() - 1] {
            let mut tampered = envelope.clone();
            tampered[index] ^= 0x01;
            assert!(
                decrypt("123456", &tampered).is_err(),
                "tampering byte {index} was accepted"
            );
        }
    }

    #[test]
    fn malformed_envelopes_and_group_codes_are_rejected() {
        for length in [0, 1, HEADER_LEN - 1, HEADER_LEN, HEADER_LEN + TAG_LEN - 1] {
            assert!(decrypt("123456", &vec![0_u8; length]).is_err());
        }
        for code in ["", "12345", "1234567", "12a456", "１２３４５６"] {
            assert!(encrypt(code, b"message").is_err(), "accepted code {code:?}");
        }
    }
}
