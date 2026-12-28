//! Ferro unified content-addressed store, incremental query engine, `TestTier`, and `Tape` shrinker.

pub mod bloom;
pub mod engine;
pub mod store;
pub mod tape;
pub mod verdict;

pub use bloom::{ForeignBloom, BLOOM_BANDS, BLOOM_BITS_PER_KEY, BLOOM_PROBES};
pub use engine::{MemoEntry, QueryEngine, QueryProvider, RecordingReads, RewindArc, WaveStats};
pub use store::{DefName, FerroStore, StoreDelta, StoreEnvelope, StoreError};
pub use tape::{
    decode_bt1, encode_bt1, is_shortlex_smaller, ReplayToken, ShrinkCursor, StepSpan, Tape,
    TapeError, TapeMode, DEFAULT_SHRINK_PROBES, MAX_TAPE_DRAWS,
};
pub use verdict::{
    FailureWitness, TestEffectFacts, TestTier, VerdictCache, VerdictKey, VerdictLookup,
    VerdictRecord,
};
