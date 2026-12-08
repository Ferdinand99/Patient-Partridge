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
//! - a second scrub of its own result gives the same bytes (it is idempotent);
//! - with a page made flat (the page named by bits 24 and 25 of the first four bytes, drawn as an
//!   image of two by one pixels; `apply_flat`): the same answer for the same bytes, and a result
//!   inside the canonical profile in which the self-check finds none of the emptied places, and that
//!   a scrub without flat pages gives back as it is; and that nothing only the flat page used is
//!   written: the last check of a flatten (`flat_leftovers`, which reads the input and what is to be
//!   written on its own) finds nothing whenever the rest of the flatten would write the file, so
//!   the rules of the scrub never leave that check anything to catch; and when the flatten is
//!   refused naming annotations that hold what the page drew, taking the offer (those annotations
//!   go with the page) names none any more.

use libfuzzer_sys::fuzz_target;
use partridge_engine::scrub::{
    apply, apply_flat, apply_flat_with, flat_leftovers, profile_problems, FlatPage, ScrubError,
    ScrubSet,
};
use partridge_engine::selfcheck::{scan, Verdict};
use partridge_protocol::CheckSpec;

fuzz_target!(|data: &[u8]| {
    let Some((head, file)) = data.split_first_chunk::<4>() else {
        return;
    };
    let bits = u32::from_le_bytes(*head);
    let set = ScrubSet::from_bits(bits & ScrubSet::ALL.bits()).unwrap_or(ScrubSet::NONE);
    flat(file, set, (bits >> 24 & 3) as usize);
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

/// The scrub with page `index` made flat.
fn flat(file: &[u8], set: ScrubSet, index: usize) {
    let page = || {
        FlatPage::new(
            index,
            2,
            1,
            false,
            &[255, 0, 0, 0, 0, 255],
            [612.0, 0.0, 0.0, 792.0, 0.0, 0.0],
        )
    };
    let first = apply_flat(file, set, &[page()], None, &mut |_| {});
    let again = apply_flat(file, set, &[page()], None, &mut |_| {});
    assert_eq!(
        first.as_ref().map(|r| &r.0),
        again.as_ref().map(|r| &r.0),
        "the answer of a flatten is not the same for the same bytes"
    );
    // The rules of the scrub leave the last check nothing to find: what only the flat page used is
    // never about to be written.
    if let Ok(left) = flat_leftovers(file, set, &[page()], None) {
        assert!(
            left.is_empty(),
            "objects only the flat page used would be written: {left:?}"
        );
    }
    // The offer for annotations takes every one of them out: none is named again.
    if matches!(&first, Err(ScrubError::Shared { annotation_pages, .. }) if !annotation_pages.is_empty())
    {
        let taken = apply_flat_with(file, set, &[page()], None, true, &mut |_| {});
        if let Err(ScrubError::Shared { annotation_pages, .. }) = &taken {
            assert!(
                annotation_pages.is_empty(),
                "the annotations taken out are named again: {annotation_pages:?}"
            );
        }
        if let Ok((out, _, _)) = taken {
            flat_result(&out, set);
        }
    }
    let Ok((out, _, _)) = first else {
        return;
    };
    flat_result(&out, set);
}

/// What a flatten writes: inside the profile, the emptied places empty, and a scrub without flat
/// pages gives it back as it is.
fn flat_result(out: &[u8], set: ScrubSet) {
    let problems = profile_problems(out);
    assert!(
        problems.is_empty(),
        "the flattened result is outside the profile: {problems:?}"
    );
    let emptied = CheckSpec {
        scrub: set.union(ScrubSet::REQUIRED),
        ..CheckSpec::default()
    };
    assert_eq!(
        scan(out, &emptied),
        Verdict::Clean,
        "a place the flatten's scrub empties holds something"
    );
    let plain = apply(out, &set).expect("a flattened file can be scrubbed again");
    assert_eq!(plain, out, "a scrub of a flattened file changed the bytes");
}
