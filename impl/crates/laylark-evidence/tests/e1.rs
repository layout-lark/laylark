//! E.1 scalar encodings and their native/WASI equality corpus.

#[path = "e1/digest.rs"]
mod digest;
#[path = "e1/exact.rs"]
mod exact;
#[path = "e1/logical_bytes.rs"]
mod logical_bytes;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}
