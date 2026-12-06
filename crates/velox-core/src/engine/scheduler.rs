use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use velox_storage::ChunkRecord;

/// Files smaller than 4 MiB download on a single stream without splitting.
pub const SINGLE_THREAD_THRESHOLD: u64 = 4 * 1024 * 1024;

/// Default minimum remaining bytes required before work-stealing splits an active chunk.
pub const DEFAULT_MIN_SPLIT_SIZE: u64 = 4 * 1024 * 1024;

#[derive(Debug)]
struct ChunkInner {
    chunk_id: u32,
    start: u64,
    /// Bytes durably written to `.dlpart` (always <= claimed <= end).
    flushed: u64,
    /// Bytes claimed into a worker's memory write buffer (never stolen).
    claimed: u64,
    /// Exclusive upper bound `[start, end)`.
    end: u64,
    /// Whether a worker currently owns this chunk.
    active: bool,
    /// Lock-free mirrors for fast progress reads.
    current_atomic: Arc<AtomicU64>,
    end_atomic: Arc<AtomicU64>,
}

impl ChunkInner {
    fn new(chunk_id: u32, start: u64, current: u64, end: u64, active: bool) -> Self {
        let clamped_cur = current.clamp(start, end);
        Self {
            chunk_id,
            start,
            flushed: clamped_cur,
            claimed: clamped_cur,
            end,
            active,
            current_atomic: Arc::new(AtomicU64::new(clamped_cur)),
            end_atomic: Arc::new(AtomicU64::new(end)),
        }
    }

    fn remaining_unclaimed(&self) -> u64 {
        self.end.saturating_sub(self.claimed)
    }

    fn is_complete(&self) -> bool {
        self.flushed >= self.end
    }

    fn to_record(&self) -> ChunkRecord {
        ChunkRecord {
            chunk_id: self.chunk_id,
            start: self.start,
            current: self.flushed,
            end: self.end,
        }
    }
}

/// Handle given to a worker owning a specific chunk slot.
#[derive(Debug, Clone)]
pub struct ChunkHandle {
    pub chunk_id: u32,
    pub start: u64,
    pub resume_from: u64,
    pub current_atomic: Arc<AtomicU64>,
    pub end_atomic: Arc<AtomicU64>,
}

/// Work-stealing dynamic chunk scheduler.
///
/// Maintains contiguous half-open ranges `[start, end)` covering `[0, total_bytes)`.
/// Idle workers first claim any unassigned incomplete chunks, and otherwise bisect the
/// active chunk with the largest remaining unclaimed byte count when `>= min_split_size`.
#[derive(Debug)]
pub struct ChunkScheduler {
    chunks: Mutex<Vec<ChunkInner>>,
    next_chunk_id: AtomicU64,
    min_split_size: u64,
    total_bytes: u64,
    downloaded_bytes: Arc<AtomicU64>,
    stealing_count: AtomicU64,
}

impl ChunkScheduler {
    /// Create a fresh scheduler partitioning `[0, total_bytes)` across `initial_chunks`.
    pub fn new(total_bytes: u64, initial_chunks: u32, min_split_size: u64) -> Self {
        let split_size = min_split_size.max(2);
        if total_bytes == 0 {
            return Self {
                chunks: Mutex::new(Vec::new()),
                next_chunk_id: AtomicU64::new(0),
                min_split_size: split_size,
                total_bytes: 0,
                downloaded_bytes: Arc::new(AtomicU64::new(0)),
                stealing_count: AtomicU64::new(0),
            };
        }

        let count = (initial_chunks.max(1) as u64).min(total_bytes) as u32;
        let base_size = total_bytes / (count as u64);
        let remainder = total_bytes % (count as u64);

        let mut chunks = Vec::with_capacity(count as usize);
        let mut cursor = 0u64;
        for id in 0..count {
            let extra = if (id as u64) < remainder { 1 } else { 0 };
            let end = cursor + base_size + extra;
            chunks.push(ChunkInner::new(id, cursor, cursor, end, false));
            cursor = end;
        }

        Self {
            chunks: Mutex::new(chunks),
            next_chunk_id: AtomicU64::new(count as u64),
            min_split_size: split_size,
            total_bytes,
            downloaded_bytes: Arc::new(AtomicU64::new(0)),
            stealing_count: AtomicU64::new(0),
        }
    }

    /// Restore a scheduler from persisted SQLite `ChunkRecord`s after crash or pause.
    pub fn from_records(total_bytes: u64, records: Vec<ChunkRecord>, min_split_size: u64) -> Self {
        let split_size = min_split_size.max(2);
        let mut max_id = 0u64;
        let mut downloaded = 0u64;
        let mut chunks = Vec::with_capacity(records.len());

        for r in records {
            max_id = max_id.max(u64::from(r.chunk_id) + 1);
            let inner = ChunkInner::new(r.chunk_id, r.start, r.current, r.end, false);
            downloaded += inner.flushed.saturating_sub(inner.start);
            chunks.push(inner);
        }

        chunks.sort_by_key(|c| c.start);

        Self {
            chunks: Mutex::new(chunks),
            next_chunk_id: AtomicU64::new(max_id),
            min_split_size: split_size,
            total_bytes,
            downloaded_bytes: Arc::new(AtomicU64::new(downloaded)),
            stealing_count: AtomicU64::new(0),
        }
    }

    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    pub fn downloaded_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.downloaded_bytes)
    }

    pub fn downloaded_bytes(&self) -> u64 {
        self.downloaded_bytes.load(Ordering::Acquire)
    }

    pub fn stealing_count(&self) -> u64 {
        self.stealing_count.load(Ordering::Acquire)
    }

    pub fn min_split_size(&self) -> u64 {
        self.min_split_size
    }

    /// Acquire work for an idle worker:
    /// 1. Claim an unassigned incomplete chunk if any exists.
    /// 2. Otherwise steal the second half of the active chunk with the largest remaining bytes
    ///    provided `remaining >= min_split_size`.
    pub fn acquire_work(&self) -> Option<ChunkHandle> {
        let Ok(mut chunks) = self.chunks.lock() else {
            return None;
        };

        // Pass 1: pick any unassigned incomplete chunk (largest remaining first, lowest start on tie).
        if let Some((idx, _)) = chunks
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.active && !c.is_complete())
            .max_by(|(_, a), (_, b)| {
                a.end
                    .saturating_sub(a.flushed)
                    .cmp(&b.end.saturating_sub(b.flushed))
                    .then_with(|| b.start.cmp(&a.start))
            })
        {
            let c = &mut chunks[idx];
            c.active = true;
            c.claimed = c.flushed;
            return Some(ChunkHandle {
                chunk_id: c.chunk_id,
                start: c.start,
                resume_from: c.flushed,
                current_atomic: Arc::clone(&c.current_atomic),
                end_atomic: Arc::clone(&c.end_atomic),
            });
        }

        // Pass 2: Work-stealing from active chunk with the largest unclaimed remaining bytes.
        let (victim_idx, remaining) = chunks
            .iter()
            .enumerate()
            .filter(|(_, c)| c.active)
            .map(|(i, c)| (i, c.remaining_unclaimed()))
            .max_by_key(|&(_, rem)| rem)?;

        if remaining < self.min_split_size {
            return None;
        }

        let new_id = self.next_chunk_id.fetch_add(1, Ordering::AcqRel) as u32;
        let (mid, old_end) = {
            let victim = &mut chunks[victim_idx];
            let rem = victim.remaining_unclaimed();
            if rem < self.min_split_size {
                return None;
            }
            let mid = victim.claimed + rem / 2;
            let old_end = victim.end;
            victim.end = mid;
            victim.end_atomic.store(mid, Ordering::Release);
            (mid, old_end)
        };

        let stolen = ChunkInner::new(new_id, mid, mid, old_end, true);
        let handle = ChunkHandle {
            chunk_id: stolen.chunk_id,
            start: stolen.start,
            resume_from: stolen.flushed,
            current_atomic: Arc::clone(&stolen.current_atomic),
            end_atomic: Arc::clone(&stolen.end_atomic),
        };
        chunks.push(stolen);
        self.stealing_count.fetch_add(1, Ordering::AcqRel);
        Some(handle)
    }

    /// Atomically claim up to `requested` bytes from the worker's chunk before appending
    /// to its memory buffer, ensuring a stealer can never steal buffered bytes.
    /// Returns `(write_offset, allowed_bytes, reached_chunk_end)`.
    pub fn claim_bytes(&self, chunk_id: u32, requested: usize) -> Option<(u64, usize, bool)> {
        let Ok(mut chunks) = self.chunks.lock() else {
            return None;
        };
        let chunk = chunks.iter_mut().find(|c| c.chunk_id == chunk_id)?;
        let remaining = chunk.end.saturating_sub(chunk.claimed);
        if remaining == 0 {
            return Some((chunk.claimed, 0, true));
        }
        let take = (remaining as usize).min(requested);
        let offset = chunk.claimed;
        chunk.claimed += take as u64;
        let reached_end = chunk.claimed >= chunk.end;
        Some((offset, take, reached_end))
    }

    /// Commit `bytes` that have been durably flushed to `.dlpart`.
    pub fn commit_flushed(&self, chunk_id: u32, bytes: u64) {
        if bytes == 0 {
            return;
        }
        if let Ok(mut chunks) = self.chunks.lock() {
            if let Some(chunk) = chunks.iter_mut().find(|c| c.chunk_id == chunk_id) {
                chunk.flushed = (chunk.flushed + bytes).min(chunk.end);
                if chunk.claimed < chunk.flushed {
                    chunk.claimed = chunk.flushed;
                }
                chunk.current_atomic.store(chunk.flushed, Ordering::Release);
                self.downloaded_bytes.fetch_add(bytes, Ordering::AcqRel);
            }
        }
    }

    /// Release ownership of a chunk (on completion, pause, or transient error).
    /// Any unclaimed/unflushed portion resets `claimed = flushed` so it can be re-acquired cleanly.
    pub fn release_chunk(&self, chunk_id: u32) {
        if let Ok(mut chunks) = self.chunks.lock() {
            if let Some(chunk) = chunks.iter_mut().find(|c| c.chunk_id == chunk_id) {
                chunk.claimed = chunk.flushed;
                chunk.active = false;
            }
        }
    }

    /// Return current remaining `[claimed, end)` range for opening a Range request.
    pub fn current_range(&self, chunk_id: u32) -> Option<(u64, u64)> {
        let Ok(chunks) = self.chunks.lock() else {
            return None;
        };
        let chunk = chunks.iter().find(|c| c.chunk_id == chunk_id)?;
        Some((chunk.flushed, chunk.end))
    }

    pub fn is_all_complete(&self) -> bool {
        let Ok(chunks) = self.chunks.lock() else {
            return false;
        };
        chunks.iter().all(ChunkInner::is_complete)
    }

    pub fn active_chunk_count(&self) -> usize {
        let Ok(chunks) = self.chunks.lock() else {
            return 0;
        };
        chunks.iter().filter(|c| c.active).count()
    }

    /// Produce a sorted snapshot of durable (`flushed`) chunk progress for SQLite & UI.
    pub fn snapshot(&self) -> Vec<ChunkRecord> {
        let Ok(chunks) = self.chunks.lock() else {
            return Vec::new();
        };
        let mut records: Vec<ChunkRecord> = chunks.iter().map(ChunkInner::to_record).collect();
        records.sort_by_key(|c| c.start);
        records
    }
}

/// Compute initial worker count according to file size and user configuration.
pub fn decide_worker_count(total_bytes: u64, requested_threads: u32) -> u32 {
    if total_bytes < SINGLE_THREAD_THRESHOLD {
        1
    } else {
        requested_threads.clamp(1, 16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_chunks_cover_total_length_seamlessly() {
        let total = 16 * 1024 * 1024 + 137;
        let sched = ChunkScheduler::new(total, 8, DEFAULT_MIN_SPLIT_SIZE);
        let snap = sched.snapshot();
        assert_eq!(snap.len(), 8);
        assert_eq!(snap[0].start, 0);

        let mut cursor = 0u64;
        for c in &snap {
            assert_eq!(c.start, cursor);
            assert_eq!(c.current, cursor);
            assert!(c.end > c.start);
            cursor = c.end;
        }
        assert_eq!(cursor, total);
    }

    #[test]
    fn work_stealing_bisects_largest_active_chunk_without_gap_or_overlap() {
        let total = 20 * 1024 * 1024;
        let sched = ChunkScheduler::new(total, 2, DEFAULT_MIN_SPLIT_SIZE);

        let w0 = sched.acquire_work().unwrap(); // [0, 10 MiB)
        let w1 = sched.acquire_work().unwrap(); // [10 MiB, 20 MiB)
        assert_eq!(w0.start, 0);
        assert_eq!(w1.start, 10 * 1024 * 1024);

        // Worker 0 makes slow progress (1 MiB), Worker 1 completes its entire 10 MiB chunk.
        let (_, take0, _) = sched.claim_bytes(w0.chunk_id, 1024 * 1024).unwrap();
        assert_eq!(take0, 1024 * 1024);
        sched.commit_flushed(w0.chunk_id, take0 as u64);

        let (_, take1, done1) = sched.claim_bytes(w1.chunk_id, 10 * 1024 * 1024).unwrap();
        assert_eq!(take1, 10 * 1024 * 1024);
        assert!(done1);
        sched.commit_flushed(w1.chunk_id, take1 as u64);
        sched.release_chunk(w1.chunk_id);

        // Worker 1 now steals half of Worker 0's remaining 9 MiB ([1 MiB, 10 MiB) -> mid = 5.5 MiB).
        let stolen = sched.acquire_work().unwrap();
        let expected_mid = 1024 * 1024 + (9 * 1024 * 1024) / 2;
        assert_eq!(stolen.start, expected_mid);
        assert_eq!(w0.end_atomic.load(Ordering::Acquire), expected_mid);
        assert_eq!(stolen.end_atomic.load(Ordering::Acquire), 10 * 1024 * 1024);
        assert_eq!(sched.stealing_count(), 1);

        // Verify full partition invariant: contiguous, non-overlapping coverage of [0, total).
        let snap = sched.snapshot();
        assert_eq!(snap.len(), 3);
        let mut cursor = 0u64;
        for c in &snap {
            assert_eq!(c.start, cursor);
            cursor = c.end;
        }
        assert_eq!(cursor, total);
    }

    #[test]
    fn refuses_split_when_all_remaining_below_min_split_size() {
        let total = 3 * 1024 * 1024; // 3 MiB < 4 MiB MIN_SPLIT_SIZE
        let sched = ChunkScheduler::new(total, 1, DEFAULT_MIN_SPLIT_SIZE);

        let w0 = sched.acquire_work().unwrap();
        assert_eq!(w0.start, 0);

        // Second idle worker must get None because remaining (3 MiB) < 4 MiB.
        assert!(sched.acquire_work().is_none());
        assert_eq!(sched.stealing_count(), 0);
    }
}
