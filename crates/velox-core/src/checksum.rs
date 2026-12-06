use md5::Md5;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use velox_storage::ChecksumAlgo;

use crate::error::{CoreError, Result};

const READ_BUF_SIZE: usize = 64 * 1024;

/// Compute streaming SHA-256 or MD5 checksum on a blocking thread pool.
pub async fn compute_file_checksum(path: &Path, algo: ChecksumAlgo) -> Result<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || compute_file_checksum_sync(&path, algo)).await?
}

fn compute_file_checksum_sync(path: &Path, algo: ChecksumAlgo) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut buf = vec![0u8; READ_BUF_SIZE];

    match algo {
        ChecksumAlgo::Sha256 => {
            let mut hasher = Sha256::new();
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(hex::encode(hasher.finalize()))
        }
        ChecksumAlgo::Md5 => {
            let mut hasher = Md5::new();
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(hex::encode(hasher.finalize()))
        }
    }
}

/// Verify a file's checksum against an expected hex digest (case-insensitive).
pub async fn verify_file_checksum(
    path: &Path,
    algo: ChecksumAlgo,
    expected_hex: &str,
) -> Result<String> {
    let actual = compute_file_checksum(path, algo).await?;
    let expected_norm = expected_hex.trim().to_ascii_lowercase();
    if actual != expected_norm {
        return Err(CoreError::ChecksumMismatch {
            algo: algo.as_str().to_string(),
            expected: expected_norm,
            actual,
        });
    }
    Ok(actual)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn streaming_sha256_and_md5_match_reference() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("payload.bin");
        // 3 MiB deterministic payload
        let mut data = vec![0u8; 3 * 1024 * 1024];
        for (i, b) in data.iter_mut().enumerate() {
            *b = ((i * 31 + 17) & 0xFF) as u8;
        }
        std::fs::write(&file_path, &data).unwrap();

        let expected_sha = hex::encode(Sha256::digest(&data));
        let expected_md5 = hex::encode(Md5::digest(&data));

        let actual_sha = compute_file_checksum(&file_path, ChecksumAlgo::Sha256)
            .await
            .unwrap();
        let actual_md5 = compute_file_checksum(&file_path, ChecksumAlgo::Md5)
            .await
            .unwrap();

        assert_eq!(actual_sha, expected_sha);
        assert_eq!(actual_md5, expected_md5);

        verify_file_checksum(
            &file_path,
            ChecksumAlgo::Sha256,
            &expected_sha.to_uppercase(),
        )
        .await
        .unwrap();

        let mismatch = verify_file_checksum(&file_path, ChecksumAlgo::Md5, "0000").await;
        assert!(matches!(mismatch, Err(CoreError::ChecksumMismatch { .. })));
    }
}
