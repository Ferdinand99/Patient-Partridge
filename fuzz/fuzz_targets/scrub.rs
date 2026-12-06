#![no_main]
//! Arbitrary bytes as the file PDFium wrote for a save, and a set of places, through the scrub of
//! hidden data (`partridge_engine::scrub::apply`, a pure function: one full rewrite of the file
//! without the places of the set). The first four bytes are the set (only the known bits count),
//! the rest is the file. It checks that:
//! - the scrub never panics and does not take long (a low `-timeout`);
//! - it gives the same answer for the same bytes;
//! - what it gives back is a full rewrite, never an update added to the bytes it was given: the
//!   input is not a prefix of it, and it is inside the canonical profile (one revision, one
//!   classic table, nothing that nothing uses, the allowlist of the verifier and the self-check);
//! - the self-check finds none of the places it emptied (the two agree);
//! - a second scrub of its own result gives the same bytes (it is idempotent).

use libfuzzer_sys::fuzz_target;
use partridge_engine::scrub::{apply, profile_problems, ScrubSet};
use partridge_engine::selfcheck::{scan, Verdict};
use partridge_protocol::CheckSpec;

fuzz_target!(|data: &[u8]| {
    let Some((head, file)) = data.split_first_chunk::<4>() else {
        return;
    };
    let set = ScrubSet::from_bits(u32::from_le_bytes(*head) & ScrubSet::ALL.bits())
        .unwrap_or(ScrubSet::NONE);
    let first = apply(file, &set);
    assert_eq!(
        first,
        apply(file, &set),
        "the answer is not the same for the same bytes"
    );
    let Ok(out) = first else {
        return;
    };
    assert!(
        !(out.len() >= file.len() && out.starts_with(file) && !file.is_empty()),
        "the result holds the input as it was (an update added to it)"
    );
    let problems = profile_problems(&out);
    assert!(
        problems.is_empty(),
        "the result is outside the profile: {problems:?}"
    );
    let emptied = CheckSpec {
        scrub: set.union(ScrubSet::REQUIRED),
        ..CheckSpec::default()
    };
    assert_eq!(
        scan(&out, &emptied),
        Verdict::Clean,
        "a place the scrub empties holds something"
    );
    let again = apply(&out, &set).expect("a scrubbed file can be scrubbed again");
    assert_eq!(again, out, "a second scrub changed the bytes");
});
