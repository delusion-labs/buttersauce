use buttersauce_worldstate::{SeqLock, Snapshot, SNAPSHOT_WORDS};

fn main() {
    let state = SeqLock::<Snapshot, SNAPSHOT_WORDS>::new(Snapshot::empty());
    let mut next = state.read();
    next.seq = next.seq.saturating_add(1);
    state.write(next);
    println!("snapshot sequence: {}", state.read().seq);
}
