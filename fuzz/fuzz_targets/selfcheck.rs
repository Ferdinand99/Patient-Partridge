#![no_main]
//! Arbitrary bytes as a saved file and a few needles, through the pure part of the self-check
//! (`partridge_engine::selfcheck::scan`: the bytes and the structure, no PDFium). See
//! `partridge_fuzz::selfcheck_input` for how the bytes are read; one run in two plants the first
//! needle into the file. It checks that:
//! - the check never panics, and does not take long (a low `-timeout`);
//! - it gives the same answer for the same bytes;
//! - the invariant of the check: when a needle stands in the file as it is (its UTF-8 bytes), the
//!   answer is never `Clean`;
//! - a `Found` answer is never empty, and the answer survives the protocol.

use libfuzzer_sys::fuzz_target;
use partridge_engine::selfcheck::{scan, Verdict};
use partridge_fuzz::{check_redact_response_caps, selfcheck_input};
use partridge_protocol::{RedactResponse, Response, ResponseBody};

fuzz_target!(|data: &[u8]| {
    let Some(input) = selfcheck_input(data) else {
        return;
    };
    let verdict = scan(&input.file, &input.spec);
    assert_eq!(
        verdict,
        scan(&input.file, &input.spec),
        "the answer is not the same for the same bytes"
    );
    let literal = input
        .texts
        .iter()
        .any(|t| input.file.windows(t.len()).any(|w| w == t.as_slice()));
    if literal {
        assert!(
            !matches!(verdict, Verdict::Clean),
            "a needle stands in the file and the check calls it clean"
        );
    }
    if let Verdict::Found(f) = &verdict {
        assert!(!f.is_empty());
    }
    let answer = RedactResponse::Checked(verdict);
    check_redact_response_caps(&answer);
    let response = Response {
        id: 1,
        body: ResponseBody::Redact(answer),
    };
    assert_eq!(Response::decode(response.encode()).unwrap(), response);
});
