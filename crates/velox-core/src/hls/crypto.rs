use aes::Aes128;
use cipher::block_padding::Pkcs7;
use cipher::{BlockDecryptMut, KeyIvInit};

use crate::error::{CoreError, Result};

type Aes128CbcDec = cbc::Decryptor<Aes128>;

/// Derive RFC 8216 default AES-128 IV from the 64-bit media sequence number (big-endian in 16 bytes).
pub fn iv_from_media_sequence(media_sequence: u64) -> [u8; 16] {
    let mut iv = [0u8; 16];
    iv[8..16].copy_from_slice(&media_sequence.to_be_bytes());
    iv
}

/// Parse an explicit HLS hex IV string (e.g., `0x0102...` or `0102...`) into 16 bytes.
pub fn parse_hex_iv(raw: &str) -> Result<[u8; 16]> {
    let trimmed = raw.trim();
    let hex_str = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);

    // Pad left with zeros if shorter than 32 hex chars (rare non-standard playlists).
    let padded = if hex_str.len() < 32 {
        format!("{:0>32}", hex_str)
    } else {
        hex_str.to_string()
    };

    let decoded = hex::decode(&padded)
        .map_err(|e| CoreError::Crypto(format!("invalid AES-128 IV hex '{raw}': {e}")))?;

    if decoded.len() != 16 {
        return Err(CoreError::Crypto(format!(
            "AES-128 IV must be 16 bytes, got {} bytes",
            decoded.len()
        )));
    }

    let mut iv = [0u8; 16];
    iv.copy_from_slice(&decoded);
    Ok(iv)
}

/// Decrypt an HLS AES-128-CBC encrypted segment completely in memory.
pub fn decrypt_aes128_cbc(ciphertext: &[u8], key: &[u8], iv: [u8; 16]) -> Result<Vec<u8>> {
    if key.len() != 16 {
        return Err(CoreError::Crypto(format!(
            "AES-128 key must be 16 bytes, got {} bytes",
            key.len()
        )));
    }
    if ciphertext.is_empty() {
        return Ok(Vec::new());
    }
    if !ciphertext.len().is_multiple_of(16) {
        return Err(CoreError::Crypto(format!(
            "AES-128-CBC ciphertext length {} is not a multiple of 16",
            ciphertext.len()
        )));
    }

    let decryptor = Aes128CbcDec::new_from_slices(key, &iv)
        .map_err(|e| CoreError::Crypto(format!("failed to initialize AES-128-CBC: {e}")))?;

    decryptor
        .decrypt_padded_vec_mut::<Pkcs7>(ciphertext)
        .map_err(|_| CoreError::Crypto("AES-128-CBC PKCS#7 unpadding failed".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cipher::BlockEncryptMut;

    type Aes128CbcEnc = cbc::Encryptor<Aes128>;

    #[test]
    fn decrypts_with_explicit_iv_and_media_sequence_iv() {
        let key = [0x11u8; 16];
        let plaintext = b"VeloxDL HLS AES-128 segment payload verifying PKCS7 padding!";

        // 1. Explicit IV
        let explicit_iv = parse_hex_iv("0x00112233445566778899aabbccddeeff").unwrap();
        let ct1 = Aes128CbcEnc::new_from_slices(&key, &explicit_iv)
            .unwrap()
            .encrypt_padded_vec_mut::<Pkcs7>(plaintext);
        let pt1 = decrypt_aes128_cbc(&ct1, &key, explicit_iv).unwrap();
        assert_eq!(pt1.as_slice(), plaintext);

        // 2. Default MEDIA-SEQUENCE IV
        let seq_iv = iv_from_media_sequence(42);
        assert_eq!(seq_iv[15], 42);
        assert_eq!(&seq_iv[0..8], &[0u8; 8]);
        let ct2 = Aes128CbcEnc::new_from_slices(&key, &seq_iv)
            .unwrap()
            .encrypt_padded_vec_mut::<Pkcs7>(plaintext);
        let pt2 = decrypt_aes128_cbc(&ct2, &key, seq_iv).unwrap();
        assert_eq!(pt2.as_slice(), plaintext);
    }
}
