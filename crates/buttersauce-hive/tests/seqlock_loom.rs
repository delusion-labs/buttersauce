//! Loom concurrency model for the production SeqLock implementation.

#![cfg(feature = "loom")]

use bytemuck::{Pod, Zeroable};
use loom::sync::Arc;
use loom::thread;

#[path = "../../buttersauce-worldstate/src/seqlock.rs"]
mod seqlock;

use seqlock::SeqLock;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Pair {
    left: u64,
    right: u64,
}

#[test]
fn production_seqlock_serializes_writers_and_never_returns_torn_values() {
    let mut model = loom::model::Builder::new();
    model.max_branches = 128;
    model.max_permutations = Some(64);
    model.preemption_bound = Some(2);
    model.max_duration = Some(std::time::Duration::from_secs(30));
    model.check(|| {
        const WORDS: usize = std::mem::size_of::<Pair>() / 8;
        let lock = Arc::new(SeqLock::<Pair, WORDS>::new(Pair { left: 1, right: 1 }));
        let first = Arc::clone(&lock);
        let second = Arc::clone(&lock);
        let reader = Arc::clone(&lock);
        let writer_a = thread::spawn(move || first.write(Pair { left: 2, right: 2 }));
        let writer_b = thread::spawn(move || second.write(Pair { left: 3, right: 3 }));
        let reader = thread::spawn(move || {
            let value = reader.read();
            assert_eq!(value.left, value.right);
            assert!((1..=3).contains(&value.left));
        });

        assert!(writer_a.join().is_ok());
        assert!(writer_b.join().is_ok());
        assert!(reader.join().is_ok());
        let final_value = lock.read();
        assert_eq!(final_value.left, final_value.right);
        assert!((2..=3).contains(&final_value.left));
    });
}
