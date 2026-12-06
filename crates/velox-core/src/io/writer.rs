use bytes::Bytes;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::error::Result;

/// Lock-free cross-platform random-access file writer.
///
/// Every blocking filesystem operation (open, sparse pre-allocation, positioned write,
/// sync, rename) runs inside `tokio::task::spawn_blocking` so Tokio worker threads are never blocked.
#[derive(Clone)]
pub struct RandomAccessFile {
    file: Arc<File>,
    path: PathBuf,
}

impl RandomAccessFile {
    /// Open or create a `.dlpart` file, optionally configuring sparse pre-allocation
    /// without synchronous zero-filling.
    pub async fn open_or_create(
        path: impl AsRef<Path>,
        expected_size: Option<u64>,
    ) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file = tokio::task::spawn_blocking({
            let path = path.clone();
            move || -> Result<File> {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent)?;
                    }
                }

                let file = OpenOptions::new()
                    .create(true)
                    .read(true)
                    .write(true)
                    .truncate(false)
                    .open(&path)?;

                if let Some(size) = expected_size {
                    preallocate_sparse_sync(&file, size)?;
                }

                Ok(file)
            }
        })
        .await??;

        Ok(Self {
            file: Arc::new(file),
            path,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Write `data` at exact file `offset` without locking or mutating a shared cursor.
    pub async fn write_all_at(&self, offset: u64, data: Bytes) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let file = Arc::clone(&self.file);
        tokio::task::spawn_blocking(move || write_all_at_sync(&file, &data, offset)).await??;
        Ok(())
    }

    /// Flush kernel buffers to disk before finalizing or checkpointing shutdown.
    pub async fn sync_data(&self) -> Result<()> {
        let file = Arc::clone(&self.file);
        tokio::task::spawn_blocking(move || -> Result<()> {
            file.sync_data()?;
            Ok(())
        })
        .await??;
        Ok(())
    }
}

/// Atomically rename the temporary `.dlpart` file to its final destination path.
pub async fn finalize_part_file(part_path: PathBuf, final_path: PathBuf) -> Result<()> {
    tokio::task::spawn_blocking(move || -> Result<()> {
        #[cfg(windows)]
        {
            if final_path.exists() {
                let _ = std::fs::remove_file(&final_path);
            }
        }
        std::fs::rename(&part_path, &final_path)?;
        Ok(())
    })
    .await??;
    Ok(())
}

/// Remove a file if it exists (non-blocking).
pub async fn remove_file_if_exists(path: PathBuf) -> Result<()> {
    tokio::task::spawn_blocking(move || -> Result<()> {
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    })
    .await??;
    Ok(())
}

#[cfg(unix)]
fn write_all_at_sync(file: &File, mut buf: &[u8], mut offset: u64) -> Result<()> {
    use std::os::unix::fs::FileExt;
    while !buf.is_empty() {
        let written = file.write_at(buf, offset)?;
        if written == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "failed to write whole buffer via write_at",
            )
            .into());
        }
        buf = &buf[written..];
        offset += written as u64;
    }
    Ok(())
}

#[cfg(windows)]
fn write_all_at_sync(file: &File, mut buf: &[u8], mut offset: u64) -> Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let written = file.seek_write(buf, offset)?;
        if written == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "failed to write whole buffer via seek_write",
            )
            .into());
        }
        buf = &buf[written..];
        offset += written as u64;
    }
    Ok(())
}

#[cfg(windows)]
fn preallocate_sparse_sync(file: &File, size: u64) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    let current_len = file.metadata()?.len();
    if current_len >= size {
        return Ok(());
    }

    let mut bytes_returned: u32 = 0;
    // SAFETY: `file` holds a valid Win32 file handle for the duration of this call,
    // and FSCTL_SET_SPARSE takes null input/output buffers.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };

    if ok != 0 {
        // Sparse flag enabled on NTFS: set_len is O(1) without zero-fill freeze.
        file.set_len(size)?;
    } else if size <= 64 * 1024 * 1024 {
        // On non-sparse filesystems (e.g. FAT32/exFAT), avoid blocking zero-fill for huge files;
        // let random writes extend on demand for large files.
        file.set_len(size)?;
    }

    Ok(())
}

#[cfg(unix)]
fn preallocate_sparse_sync(file: &File, size: u64) -> Result<()> {
    let current_len = file.metadata()?.len();
    if current_len < size {
        file.set_len(size)?;
    }
    Ok(())
}
