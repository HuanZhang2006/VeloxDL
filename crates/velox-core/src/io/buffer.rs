use bytes::Bytes;

use crate::error::Result;
use crate::io::writer::RandomAccessFile;

/// Per-worker 256 KiB write buffer to amortize syscall and thread-pool dispatch overhead.
pub const DEFAULT_WRITE_BUFFER_SIZE: usize = 256 * 1024;

pub struct WorkerWriteBuffer {
    file: RandomAccessFile,
    buf: Vec<u8>,
    capacity: usize,
    base_offset: u64,
}

impl WorkerWriteBuffer {
    pub fn new(file: RandomAccessFile, start_offset: u64) -> Self {
        Self::with_capacity(file, start_offset, DEFAULT_WRITE_BUFFER_SIZE)
    }

    pub fn with_capacity(file: RandomAccessFile, start_offset: u64, capacity: usize) -> Self {
        let cap = capacity.max(4096);
        Self {
            file,
            buf: Vec::with_capacity(cap),
            capacity: cap,
            base_offset: start_offset,
        }
    }

    pub fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    /// Append bytes; if the buffer reaches capacity, flushes to disk and returns
    /// the number of bytes durably written in this call.
    pub async fn push(&mut self, data: &[u8]) -> Result<u64> {
        if data.is_empty() {
            return Ok(0);
        }

        let mut total_flushed = 0u64;
        let mut remaining = data;

        while !remaining.is_empty() {
            let space = self.capacity.saturating_sub(self.buf.len());
            if space == 0 {
                total_flushed += self.flush().await?;
                continue;
            }

            let take = space.min(remaining.len());
            self.buf.extend_from_slice(&remaining[..take]);
            remaining = &remaining[take..];

            if self.buf.len() >= self.capacity {
                total_flushed += self.flush().await?;
            }
        }

        Ok(total_flushed)
    }

    /// Flush all buffered bytes to disk and advance `base_offset`.
    /// Returns the number of bytes written.
    pub async fn flush(&mut self) -> Result<u64> {
        if self.buf.is_empty() {
            return Ok(0);
        }
        let len = self.buf.len() as u64;
        let offset = self.base_offset;
        let payload = Bytes::from(std::mem::replace(
            &mut self.buf,
            Vec::with_capacity(self.capacity),
        ));
        self.file.write_all_at(offset, payload).await?;
        self.base_offset += len;
        Ok(len)
    }
}
