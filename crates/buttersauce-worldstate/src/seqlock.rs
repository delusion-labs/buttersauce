//! Sound lock-free SeqLock using `[AtomicU64; WORDS]` word-atomic operations.
//! Eliminates `read_volatile` / `write_volatile` data-race UB in Rust's memory model.
//! Readers never take locks and never allocate; writers serialize externally.

#[cfg(feature = "loom")]
use loom::sync::{
    atomic::{fence, AtomicU64, Ordering},
    Mutex,
};
#[cfg(not(feature = "loom"))]
use std::sync::{
    atomic::{fence, AtomicU64, Ordering},
    Mutex,
};

#[cfg(feature = "loom")]
const SPIN_YIELD_THRESHOLD: u32 = 2;
#[cfg(not(feature = "loom"))]
const SPIN_YIELD_THRESHOLD: u32 = 1000;

#[cfg(feature = "loom")]
fn yield_thread() {
    loom::thread::yield_now();
}

#[cfg(not(feature = "loom"))]
fn yield_thread() {
    std::thread::yield_now();
}

#[repr(align(64))]
pub struct SeqLock<T: bytemuck::Pod + Send + Sync, const WORDS: usize> {
    seq: AtomicU64,
    words: [AtomicU64; WORDS],
    writer: Mutex<()>,
    _marker: std::marker::PhantomData<T>,
}

impl<T: bytemuck::Pod + Send + Sync, const WORDS: usize> SeqLock<T, WORDS> {
    pub fn new(initial: T) -> Self {
        assert_eq!(
            std::mem::size_of::<T>(),
            WORDS * 8,
            "WORDS must equal size_of::<T>() / 8"
        );
        assert!(
            std::mem::align_of::<T>() <= 8,
            "alignment > 8 not supported"
        );
        let bytes = bytemuck::bytes_of(&initial);
        let words = std::array::from_fn(|index| {
            let start = index * 8;
            let mut word = [0; 8];
            word.copy_from_slice(&bytes[start..start + 8]);
            AtomicU64::new(u64::from_ne_bytes(word))
        });
        Self {
            seq: AtomicU64::new(0),
            words,
            writer: Mutex::new(()),
            _marker: std::marker::PhantomData,
        }
    }

    /// Readers retry if a writer changed any word during the snapshot.
    #[inline]
    pub fn read(&self) -> T {
        let mut spins = 0u32;
        loop {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                spins = spins.wrapping_add(1);
                if spins >= SPIN_YIELD_THRESHOLD {
                    spins = 0;
                    yield_thread();
                } else {
                    std::hint::spin_loop();
                }
                continue;
            }
            let mut buf = [0u64; WORDS];
            for (dst, src) in buf.iter_mut().zip(self.words.iter()) {
                *dst = src.load(Ordering::Relaxed);
            }
            fence(Ordering::Acquire);
            let s2 = self.seq.load(Ordering::Relaxed);
            if s1 == s2 {
                let bytes = bytemuck::cast_slice::<u64, u8>(&buf);
                return bytemuck::pod_read_unaligned(bytes);
            }
            spins = spins.wrapping_add(1);
            if spins >= SPIN_YIELD_THRESHOLD {
                spins = 0;
                yield_thread();
            } else {
                std::hint::spin_loop();
            }
        }
    }

    /// Publish one complete value; concurrent writers are serialized internally.
    #[inline]
    pub fn write(&self, val: T) {
        let _writer = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bytes = bytemuck::bytes_of(&val);
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s.wrapping_add(1), Ordering::Release);
        fence(Ordering::Release);
        for (index, dst) in self.words.iter().enumerate() {
            let start = index * 8;
            let mut word = [0; 8];
            word.copy_from_slice(&bytes[start..start + 8]);
            dst.store(u64::from_ne_bytes(word), Ordering::Relaxed);
        }
        fence(Ordering::Release);
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }
}

#[cfg(all(test, not(feature = "loom")))]
mod tests {
    use super::*;
    use crate::snapshot::{Snapshot, SNAPSHOT_WORDS};

    #[test]
    fn snapshot_round_trip_uses_initialized_words() {
        let lock = SeqLock::<Snapshot, SNAPSHOT_WORDS>::new(Snapshot::empty());
        let mut value = Snapshot::empty();
        value.seq = 42;
        value.gpu_util = 73;
        value.set_branch("miri-round-trip");

        lock.write(value);

        let read = lock.read();
        assert_eq!(read.seq, value.seq);
        assert_eq!(read.gpu_util, value.gpu_util);
        assert_eq!(read.branch_str(), value.branch_str());
    }
}
