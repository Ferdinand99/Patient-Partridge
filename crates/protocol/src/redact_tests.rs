//! Tests of the redaction messages: round trips, every cap at the cap and one past it, and the
//! needles that never show.

use crate::redact::*;
use crate::{ProtocolError, Request, RequestBody, Response, ResponseBody};

fn spec() -> CheckSpec {
    CheckSpec {
        scrub: ScrubSet::INFO.union(ScrubSet::ONE_REVISION),
        needles: vec![
            Needle::text(NeedleKind::Text, "Ola Nordmann"),
            Needle::text(NeedleKind::Field, "Kari \u{e6}\u{f8}\u{e5} 4471"),
            Needle {
                kind: NeedleKind::ImageSha256,
                bytes: vec![7; IMAGE_HASH_LEN],
            },
        ],
        regions: vec![CheckRegion {
            page: 2,
            rect: [72.0, 400.5, 122.0, 450.0],
            fill: [0, 0, 0],
        }],
    }
}

fn check(spec: CheckSpec) -> Request {
    Request {
        id: 31,
        body: RequestBody::Redact(RedactRequest::Check { doc: 4, spec }),
    }
}

fn checked(verdict: Verdict) -> Response {
    Response {
        id: 32,
        body: ResponseBody::Redact(RedactResponse::Checked(verdict)),
    }
}

#[test]
fn a_check_round_trips_and_has_one_encoding() {
    let request = check(spec());
    let bytes = request.encode();
    let back = Request::decode(&bytes).unwrap();
    assert_eq!(back, request);
    assert_eq!(back.encode(), bytes);
    // The room made for the frame is all it needs: it never grows (and leaves no copy behind).
    let RequestBody::Redact(r) = &request.body else {
        unreachable!()
    };
    assert!(bytes.len() <= r.encoded_len());
}

#[test]
fn every_verdict_round_trips() {
    let all_findings: Vec<Finding> = Place::ALL
        .iter()
        .map(|p| Finding {
            place: *p,
            needle: Some(NeedleKind::Text),
            count: 3,
        })
        .chain([Finding {
            place: Place::Scrub,
            needle: None,
            count: u32::MAX,
        }])
        .collect();
    let mut verdicts = vec![Verdict::Clean, Verdict::Found(all_findings)];
    verdicts.extend(Unchecked::ALL.iter().map(|u| Verdict::CouldNotCheck(*u)));
    for kind in NeedleKind::ALL {
        verdicts.push(Verdict::Found(vec![Finding {
            place: Place::Bytes,
            needle: Some(kind),
            count: 1,
        }]));
    }
    for verdict in verdicts {
        let response = checked(verdict);
        let bytes = response.encode();
        let back = Response::decode(bytes.clone()).unwrap();
        assert_eq!(back, response);
        assert_eq!(back.encode(), bytes);
    }
}

#[test]
fn a_finding_of_nothing_is_never_read_as_clean() {
    let bytes = checked(Verdict::Found(Vec::new())).encode();
    assert_eq!(
        Response::decode(bytes).unwrap().body,
        ResponseBody::Redact(RedactResponse::Checked(Verdict::CouldNotCheck(
            Unchecked::BadStructure
        )))
    );
    // A peer that writes "found, none" is refused, and so is a finding seen no times.
    let mut bytes = checked(Verdict::Found(vec![Finding {
        place: Place::Bytes,
        needle: None,
        count: 1,
    }]))
    .encode();
    let at = 1 + 4 + 1;
    bytes[at..at + 4].copy_from_slice(&0u32.to_le_bytes());
    assert!(matches!(
        Response::decode(bytes[..at + 4].to_vec()),
        Err(ProtocolError::InvalidLength)
    ));
    let mut once = checked(Verdict::Found(vec![Finding {
        place: Place::Bytes,
        needle: None,
        count: 1,
    }]))
    .encode();
    let end = once.len();
    once[end - 4..].copy_from_slice(&0u32.to_le_bytes());
    assert!(matches!(
        Response::decode(once),
        Err(ProtocolError::InvalidLength)
    ));
}

#[test]
fn unknown_values_are_refused() {
    let clean = checked(Verdict::Clean).encode();
    let mut bad = clean.clone();
    *bad.last_mut().unwrap() = 9;
    assert!(matches!(
        Response::decode(bad),
        Err(ProtocolError::UnknownValue(9))
    ));
    let found = checked(Verdict::Found(vec![Finding {
        place: Place::Image,
        needle: Some(NeedleKind::ImageSha256),
        count: 2,
    }]))
    .encode();
    let place_at = found.len() - 6;
    for (at, value) in [(place_at, 0u8), (place_at, 18), (place_at + 1, 9)] {
        let mut bad = found.clone();
        bad[at] = value;
        assert!(
            matches!(Response::decode(bad), Err(ProtocolError::UnknownValue(v)) if v == value),
            "{value} at {at}"
        );
    }
    let mut unchecked = checked(Verdict::CouldNotCheck(Unchecked::Pdfium)).encode();
    *unchecked.last_mut().unwrap() = 0;
    assert!(matches!(
        Response::decode(unchecked),
        Err(ProtocolError::UnknownValue(0))
    ));
}

#[test]
fn the_caps_hold_at_the_cap_and_one_past_it() {
    // Needles: as many as the cap, and of the longest length.
    let long = "x".repeat(MAX_NEEDLE_LEN);
    let at_cap = CheckSpec {
        needles: (0..MAX_NEEDLES)
            .map(|_| Needle::text(NeedleKind::Text, &long))
            .collect(),
        ..CheckSpec::default()
    };
    let request = check(at_cap);
    assert_eq!(Request::decode(&request.encode()).unwrap(), request);

    // One needle too many: the encoder writes the cap, a decoder refuses a count past it.
    let mut over = request.clone();
    if let RequestBody::Redact(RedactRequest::Check { spec, .. }) = &mut over.body {
        spec.needles
            .push(Needle::text(NeedleKind::Text, "one more"));
    }
    let bytes = over.encode();
    let decoded = Request::decode(&bytes).unwrap();
    assert_eq!(decoded, request);
    let count_at = 1 + 4 + 4 + 4;
    let mut forged = bytes.clone();
    forged[count_at..count_at + 4].copy_from_slice(&(MAX_NEEDLES as u32 + 1).to_le_bytes());
    assert!(matches!(
        Request::decode(&forged),
        Err(ProtocolError::InvalidLength)
    ));

    // A needle one byte too long, an empty needle, a needle of blanks, text that is not UTF-8 and
    // a hash of the wrong length are refused by the decoder and left out by the encoder.
    for bad in [
        Needle::text(NeedleKind::Text, &"y".repeat(MAX_NEEDLE_LEN + 1)),
        Needle::text(NeedleKind::Text, ""),
        Needle::text(NeedleKind::Text, " \n "),
        Needle {
            kind: NeedleKind::Field,
            bytes: vec![0xff, 0xfe],
        },
        Needle {
            kind: NeedleKind::ImageSha256,
            bytes: vec![1; IMAGE_HASH_LEN - 1],
        },
    ] {
        assert!(!bad.is_valid());
        let mut raw = vec![120u8];
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(&4u32.to_le_bytes());
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.push(bad.kind as u8);
        raw.extend_from_slice(&(bad.bytes.len() as u32).to_le_bytes());
        raw.extend_from_slice(&bad.bytes);
        raw.extend_from_slice(&0u32.to_le_bytes());
        assert!(Request::decode(&raw).is_err(), "{bad:?} was read");
        let left_out = check(CheckSpec {
            needles: vec![bad, Needle::text(NeedleKind::Text, "kept")],
            ..CheckSpec::default()
        });
        let RequestBody::Redact(RedactRequest::Check { spec, .. }) =
            Request::decode(&left_out.encode()).unwrap().body
        else {
            unreachable!()
        };
        assert_eq!(spec.needles.len(), 1);
    }

    // Regions: the cap, and one past it.
    let region = CheckRegion {
        page: 0,
        rect: [0.0, 0.0, 10.0, 10.0],
        fill: [255, 255, 255],
    };
    let at_cap = check(CheckSpec {
        regions: vec![region; MAX_CHECK_REGIONS],
        ..CheckSpec::default()
    });
    assert_eq!(Request::decode(&at_cap.encode()).unwrap(), at_cap);
    let over = check(CheckSpec {
        regions: vec![region; MAX_CHECK_REGIONS + 1],
        ..CheckSpec::default()
    });
    assert_eq!(Request::decode(&over.encode()).unwrap(), at_cap);
    let mut forged = at_cap.encode();
    let count_at = 1 + 4 + 4 + 4 + 4;
    forged[count_at..count_at + 4].copy_from_slice(&(MAX_CHECK_REGIONS as u32 + 1).to_le_bytes());
    assert!(matches!(
        Request::decode(&forged),
        Err(ProtocolError::InvalidLength)
    ));

    // Findings: the cap, and one past it.
    let finding = Finding {
        place: Place::Stream,
        needle: Some(NeedleKind::Text),
        count: 1,
    };
    let at_cap = checked(Verdict::Found(vec![finding; MAX_FINDINGS]));
    assert_eq!(Response::decode(at_cap.encode()).unwrap(), at_cap);
    let over = checked(Verdict::Found(vec![finding; MAX_FINDINGS + 1]));
    assert_eq!(Response::decode(over.encode()).unwrap(), at_cap);
    let mut forged = at_cap.encode();
    forged[6..10].copy_from_slice(&(MAX_FINDINGS as u32 + 1).to_le_bytes());
    assert!(matches!(
        Response::decode(forged),
        Err(ProtocolError::InvalidLength)
    ));
}

#[test]
fn a_region_that_is_not_a_box_is_refused() {
    for rect in [
        [10.0, 0.0, 10.0, 5.0],
        [0.0, 5.0, 10.0, 5.0],
        [10.0, 0.0, 0.0, 5.0],
        [0.0, 0.0, f32::NAN, 5.0],
        [0.0, 0.0, f32::INFINITY, 5.0],
        [0.0, 0.0, 2.0e6, 5.0],
    ] {
        let region = CheckRegion {
            page: 0,
            rect,
            fill: [0, 0, 0],
        };
        let mut raw = vec![120u8];
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(&4u32.to_le_bytes());
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(&region.page.to_le_bytes());
        for v in region.rect {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        raw.extend_from_slice(&region.fill);
        assert!(Request::decode(&raw).is_err(), "{rect:?} was read");
    }
}

#[test]
fn a_spec_of_nothing_and_unknown_scrub_bits_are_refused() {
    let nothing = check(CheckSpec::default()).encode();
    assert!(matches!(
        Request::decode(&nothing),
        Err(ProtocolError::InvalidLength)
    ));
    assert_eq!(
        ScrubSet::from_bits(ScrubSet::ALL.bits()),
        Some(ScrubSet::ALL)
    );
    assert_eq!(ScrubSet::from_bits(ScrubSet::ALL.bits() + 1), None);
    let mut forged = check(spec()).encode();
    forged[9..13].copy_from_slice(&(ScrubSet::ALL.bits() + 1).to_le_bytes());
    assert!(matches!(
        Request::decode(&forged),
        Err(ProtocolError::UnknownValue(20))
    ));
    // Each place of the scrub is a bit of its own, and the set of all is their union.
    let places = [
        ScrubSet::INFO,
        ScrubSet::METADATA,
        ScrubSet::OUTLINES,
        ScrubSet::STRUCTURE,
        ScrubSet::THUMBNAILS,
        ScrubSet::PIECE_INFO,
        ScrubSet::ATTACHMENTS,
        ScrubSet::SCRIPTS,
        ScrubSet::RICH_TEXT,
        ScrubSet::FIELD_VALUES,
        ScrubSet::ONE_REVISION,
    ];
    let mut all = ScrubSet::NONE;
    for p in places {
        assert_eq!(p.bits().count_ones(), 1);
        assert!(!all.contains(p));
        all = all.union(p);
    }
    // The first eleven are what the verifier's `scrubbed` asks for (protocol 14).
    assert_eq!(all, ScrubSet::SCRUBBED);
    // Protocol 15: every place is a bit of its own, named, in the order of the bits, and the set of
    // all is their union.
    let mut every = ScrubSet::NONE;
    for (i, p) in ScrubSet::PLACES.into_iter().enumerate() {
        assert_eq!(p.bits(), 1 << i);
        let name = p.name().expect("a place has a name");
        assert_eq!(ScrubSet::from_name(name), Some(p));
        every = every.union(p);
    }
    assert_eq!(every, ScrubSet::ALL);
    assert_eq!(ScrubSet::ALL.places().count(), ScrubSet::PLACES.len());
    assert!(ScrubSet::ALL.name().is_none() && ScrubSet::NONE.name().is_none());
    assert!(ScrubSet::DEFAULT.contains(ScrubSet::REQUIRED));
    // What the profile needs gone is always gone; the form and what the person wrote stay unless
    // asked.
    for p in [
        ScrubSet::THUMBNAILS,
        ScrubSet::PIECE_INFO,
        ScrubSet::ATTACHMENTS,
        ScrubSet::SCRIPTS,
        ScrubSet::MEDIA,
        ScrubSet::ONE_REVISION,
    ] {
        assert!(ScrubSet::REQUIRED.contains(p), "{:?}", p.name());
    }
    for p in [
        ScrubSet::FORM,
        ScrubSet::SIGNATURES,
        ScrubSet::FIELD_VALUES,
        ScrubSet::ANNOT_AUTHORS,
        ScrubSet::ANNOT_CONTENTS,
        ScrubSet::POPUPS,
        ScrubSet::RICH_TEXT,
    ] {
        assert!(!ScrubSet::DEFAULT.contains(p), "{:?}", p.name());
    }
}

fn report() -> ScrubReport {
    let mut r = ScrubReport::default();
    r.add(ScrubSet::METADATA, 3);
    r.add(ScrubSet::INFO, 1);
    r.add(ScrubSet::MEDIA, 2);
    r.add(ScrubSet::METADATA, 1);
    r.add(ScrubSet::OUTLINES, 0);
    r.hidden_layers = 2;
    r.hidden_pages_total = 3;
    r.hidden_pages = vec![0, 4, 7];
    r
}

#[test]
fn a_report_counts_each_place_once_in_order() {
    let r = report();
    assert_eq!(
        r.counts,
        vec![
            (ScrubSet::INFO, 1),
            (ScrubSet::METADATA, 4),
            (ScrubSet::MEDIA, 2)
        ]
    );
    assert_eq!(r.count(ScrubSet::METADATA), 4);
    assert_eq!(r.count(ScrubSet::OUTLINES), 0);
    // A set of more than one place is not a place.
    let mut odd = ScrubReport::default();
    odd.add(ScrubSet::ALL, 5);
    assert!(odd.counts.is_empty());
}

#[test]
fn the_scrub_messages_round_trip_and_have_one_encoding() {
    for body in [
        RequestBody::Redact(RedactRequest::Survey { doc: 7 }),
        RequestBody::Redact(RedactRequest::Scrub {
            doc: 7,
            set: ScrubSet::DEFAULT,
        }),
        RequestBody::Redact(RedactRequest::Scrub {
            doc: 1,
            set: ScrubSet::ALL,
        }),
    ] {
        let request = Request { id: 5, body };
        let bytes = request.encode();
        let back = Request::decode(&bytes).unwrap();
        assert_eq!(back, request);
        assert_eq!(back.encode(), bytes);
        let RequestBody::Redact(r) = &request.body else {
            unreachable!()
        };
        assert!(bytes.len() <= r.encoded_len());
        assert!(!r.carries_secrets());
    }
    let mut many = report();
    many.hidden_pages_total = 5_000;
    many.hidden_pages = (0..MAX_REPORT_PAGES as u32).collect();
    for body in [
        RedactResponse::Surveyed(report()),
        RedactResponse::Scrubbed(report()),
        RedactResponse::Scrubbed(ScrubReport::default()),
        RedactResponse::Surveyed(many),
    ] {
        let response = Response {
            id: 9,
            body: ResponseBody::Redact(body),
        };
        let bytes = response.encode();
        let back = Response::decode(bytes.clone()).unwrap();
        assert_eq!(back, response);
        assert_eq!(back.encode(), bytes);
    }
}

#[test]
fn a_scrub_of_unknown_places_and_a_report_out_of_shape_are_refused() {
    let mut forged = Request {
        id: 5,
        body: RequestBody::Redact(RedactRequest::Scrub {
            doc: 1,
            set: ScrubSet::ALL,
        }),
    }
    .encode();
    let at = forged.len() - 4;
    forged[at..].copy_from_slice(&(ScrubSet::ALL.bits() + 1).to_le_bytes());
    assert!(matches!(
        Request::decode(&forged),
        Err(ProtocolError::UnknownValue(20))
    ));
    let good = Response {
        id: 9,
        body: ResponseBody::Redact(RedactResponse::Scrubbed(report())),
    }
    .encode();
    // The report starts after the tag and the id (and the frame's length, see `encode`).
    let start = good.len() - (1 + 3 * 5 + 4 + 4 + 4 + 3 * 4);
    let edit = |f: &dyn Fn(&mut Vec<u8>)| {
        let mut b = good.clone();
        f(&mut b);
        Response::decode(b)
    };
    // A place out of order (METADATA before INFO).
    assert!(edit(&|b| b.swap(start + 1, start + 6)).is_err());
    // The same place twice.
    assert!(edit(&|b| b[start + 6] = b[start + 1]).is_err());
    // A place that is no place.
    assert!(edit(&|b| b[start + 1] = 40).is_err());
    // A count of nothing.
    assert!(edit(&|b| b[start + 2..start + 6].copy_from_slice(&0u32.to_le_bytes())).is_err());
    // More pages listed than there are.
    let total = start + 16 + 4;
    assert!(edit(&|b| b[total..total + 4].copy_from_slice(&1u32.to_le_bytes())).is_err());
}

#[test]
fn a_needle_never_shows_in_debug_and_its_frame_is_a_secret() {
    let request = check(spec());
    let shown = format!("{request:?} {:?}", spec().needles);
    assert!(!shown.contains("Ola"));
    assert!(!shown.contains("Kari"));
    assert!(shown.contains("Needle(text, 12 bytes)"));
    assert!(request.carries_secrets());
    // A check of regions alone carries nothing secret.
    let regions = check(CheckSpec {
        regions: spec().regions,
        ..CheckSpec::default()
    });
    assert!(!regions.carries_secrets());
    // The names of the kinds, places and reasons are stable and distinct.
    let mut names = std::collections::HashSet::new();
    for n in NeedleKind::ALL.iter().map(|k| k.name()) {
        assert!(names.insert(n));
    }
    let mut names = std::collections::HashSet::new();
    for n in Place::ALL.iter().map(|k| k.name()) {
        assert!(names.insert(n));
    }
    let mut names = std::collections::HashSet::new();
    for n in Unchecked::ALL.iter().map(|k| k.name()) {
        assert!(names.insert(n));
    }
}

#[test]
fn wiping_overwrites_every_byte() {
    let mut bytes = b"Ola Nordmann".to_vec();
    wipe_bytes(&mut bytes);
    assert!(bytes.iter().all(|b| *b == 0));
    assert_eq!(bytes.len(), 12);
}

#[test]
fn a_truncated_check_is_refused_at_every_length() {
    let bytes = check(spec()).encode();
    for len in 0..bytes.len() {
        assert!(Request::decode(&bytes[..len]).is_err(), "{len}");
    }
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(matches!(
        Request::decode(&longer),
        Err(ProtocolError::TrailingBytes(1))
    ));
}

fn flatten_spec() -> FlattenSpec {
    FlattenSpec {
        pages: vec![0, 3, 2],
        dpi: 300,
        gray: true,
        burn: vec![CheckRegion {
            page: 3,
            rect: [72.0, 400.5, 122.0, 450.0],
            fill: [20, 20, 20],
        }],
        into_new: false,
        drop_shared: false,
    }
}

#[test]
fn the_flatten_messages_round_trip_and_have_one_encoding() {
    let new_document = FlattenSpec {
        pages: Vec::new(),
        dpi: FLATTEN_DEFAULT_DPI,
        gray: false,
        burn: Vec::new(),
        into_new: true,
        drop_shared: false,
    };
    let drop_shared = FlattenSpec {
        drop_shared: true,
        ..flatten_spec()
    };
    for spec in [flatten_spec(), new_document, drop_shared] {
        assert!(spec.is_valid());
        let request = Request {
            id: 5,
            body: RequestBody::Redact(RedactRequest::Flatten { doc: 7, spec }),
        };
        let bytes = request.encode();
        let back = Request::decode(&bytes).unwrap();
        assert_eq!(back, request);
        assert_eq!(back.encode(), bytes);
        let RequestBody::Redact(r) = &request.body else {
            unreachable!()
        };
        assert!(bytes.len() <= r.encoded_len());
        assert!(!r.carries_secrets());
    }
    let report = FlattenReport {
        pages: 3,
        lowered: 1,
        lowest_dpi: 117,
        text_pages: 2,
        links: 4,
        annotations: 1,
        fields: 2,
        structure: true,
        scrub: report(),
    };
    let shared = FlattenShared {
        pages: vec![1, 4],
        annotation_pages: vec![2],
    };
    for body in [
        RedactResponse::Flattened(report),
        RedactResponse::Flattened(FlattenReport::default()),
        RedactResponse::FlattenShared(shared),
        RedactResponse::FlattenShared(FlattenShared::default()),
    ] {
        let response = Response {
            id: 9,
            body: ResponseBody::Redact(body),
        };
        let bytes = response.encode();
        let back = Response::decode(bytes.clone()).unwrap();
        assert_eq!(back, response);
        assert_eq!(back.encode(), bytes);
    }
}

/// The flags of a flatten have three bits; a fourth is refused, and a list of shared pages longer
/// than the bytes that follow is refused before anything is kept.
#[test]
fn a_flatten_with_an_unknown_flag_or_a_list_too_long_is_refused() {
    let request = Request {
        id: 5,
        body: RequestBody::Redact(RedactRequest::Flatten {
            doc: 7,
            spec: flatten_spec(),
        }),
    };
    let bytes = request.encode();
    // The flags follow the pages and the resolution (300 dpi, grey: flag 1).
    let at = bytes.windows(3).position(|w| w == [44, 1, 1]).unwrap() + 2;
    let mut bad = bytes.clone();
    bad[at] = 8;
    assert!(Request::decode(&bad).is_err());
    bad[at] = 5;
    assert!(Request::decode(&bad).is_ok());
    let response = Response {
        id: 9,
        body: ResponseBody::Redact(RedactResponse::FlattenShared(FlattenShared {
            pages: vec![1],
            annotation_pages: Vec::new(),
        })),
    };
    let mut bytes = response.encode();
    let n = bytes.len();
    // The count of the first list (before its one page and the count of the second list), made
    // far larger than the rest of the message.
    let first = n - 4 - 4 - 4;
    assert_eq!(bytes[first..first + 4], 1u32.to_le_bytes());
    bytes[first..first + 4].copy_from_slice(&5000u32.to_le_bytes());
    assert!(Response::decode(bytes).is_err());
}

#[test]
fn a_flatten_that_cannot_be_used_is_not_valid() {
    let ok = flatten_spec();
    let bad = [
        // A resolution off the list.
        FlattenSpec {
            dpi: 72,
            ..ok.clone()
        },
        FlattenSpec {
            dpi: 600,
            ..ok.clone()
        },
        // No pages, or a page twice.
        FlattenSpec {
            pages: Vec::new(),
            ..ok.clone()
        },
        FlattenSpec {
            pages: vec![1, 1],
            burn: Vec::new(),
            ..ok.clone()
        },
        // A new document names no pages.
        FlattenSpec {
            into_new: true,
            drop_shared: false,
            ..ok.clone()
        },
        // A box on a page that is not made flat, a box that is no box, a colour in grey.
        FlattenSpec {
            burn: vec![CheckRegion {
                page: 9,
                ..ok.burn[0]
            }],
            ..ok.clone()
        },
        FlattenSpec {
            burn: vec![CheckRegion {
                rect: [10.0, 10.0, 10.0, 20.0],
                ..ok.burn[0]
            }],
            ..ok.clone()
        },
        FlattenSpec {
            burn: vec![CheckRegion {
                fill: [0, 0, 1],
                ..ok.burn[0]
            }],
            ..ok.clone()
        },
        // More than the caps.
        FlattenSpec {
            pages: (0..=MAX_FLATTEN_PAGES as u32).collect(),
            burn: Vec::new(),
            ..ok.clone()
        },
        FlattenSpec {
            burn: vec![ok.burn[0]; MAX_BURN + 1],
            ..ok.clone()
        },
    ];
    for spec in bad {
        assert!(!spec.is_valid(), "{spec:?}");
    }
    // At the caps: still valid.
    let full = FlattenSpec {
        pages: (0..MAX_FLATTEN_PAGES as u32).collect(),
        burn: vec![ok.burn[0]; MAX_BURN],
        ..ok.clone()
    };
    assert!(full.is_valid());
    // A colour box in colour is fine; in grey it must be a grey.
    assert!(FlattenSpec {
        gray: false,
        burn: vec![CheckRegion {
            fill: [255, 0, 0],
            ..ok.burn[0]
        }],
        ..ok.clone()
    }
    .is_valid());
}

#[test]
fn a_flatten_out_of_shape_is_refused_by_the_decoder() {
    let good = Request {
        id: 5,
        body: RequestBody::Redact(RedactRequest::Flatten {
            doc: 7,
            spec: flatten_spec(),
        }),
    }
    .encode();
    assert!(Request::decode(&good).is_ok());
    // The payload: the tag (1), the id (4), the document (4), then the spec: the count of pages
    // (4), three pages (12), the resolution (2), the flags (1).
    let at_dpi = 1 + 4 + 4 + 4 + 12;
    let mut forged = good.clone();
    forged[at_dpi..at_dpi + 2].copy_from_slice(&120u16.to_le_bytes());
    assert!(matches!(
        Request::decode(&forged),
        Err(ProtocolError::InvalidLength)
    ));
    let mut forged = good.clone();
    forged[at_dpi + 2] = 8;
    assert!(matches!(
        Request::decode(&forged),
        Err(ProtocolError::UnknownValue(8))
    ));
    // A page named twice.
    let mut forged = good.clone();
    forged[1 + 4 + 4 + 4..1 + 4 + 4 + 8].copy_from_slice(&3u32.to_le_bytes());
    assert!(matches!(
        Request::decode(&forged),
        Err(ProtocolError::InvalidLength)
    ));
    // A count of pages larger than the frame.
    let mut forged = good.clone();
    forged[1 + 4 + 4..1 + 4 + 4 + 4].copy_from_slice(&9_999u32.to_le_bytes());
    assert!(Request::decode(&forged).is_err());
    // A report whose lowered pages are more than its pages.
    let mut bytes = Response {
        id: 9,
        body: ResponseBody::Redact(RedactResponse::Flattened(FlattenReport {
            pages: 1,
            ..FlattenReport::default()
        })),
    }
    .encode();
    bytes[1 + 4 + 4..1 + 4 + 8].copy_from_slice(&2u32.to_le_bytes());
    assert!(matches!(
        Response::decode(bytes),
        Err(ProtocolError::InvalidLength)
    ));
}

fn plan_spec(n: usize) -> PlanSpec {
    PlanSpec {
        marks: (0..n)
            .map(|i| Mark {
                page: i as u32 % 3,
                rect: [10.0, 20.0, 30.0 + i as f32, 40.0],
                kind: if i % 3 == 2 {
                    MarkKind::Partial
                } else {
                    MarkKind::Objects
                },
                drawn: i % 2 == 0,
            })
            .collect(),
        fill: [1, 2, 3],
        flatten_refused: true,
        clear_shared_fields: false,
        foreign: ForeignRedacts::Keep,
    }
}

fn planned() -> RedactPlan {
    RedactPlan {
        id: 0xDEAD_BEEF_0000_0007,
        items: vec![PlanItem {
            page: 1,
            kind: ItemKind::Widget,
            rect: [1.0, 2.0, 3.0, 4.0],
        }],
        flattened: vec![4],
        refusals: vec![PageRefusal {
            page: 2,
            why: Refusal::SharedField,
        }],
        also_on: vec![5, 6],
        also_marks: vec![PlanItem {
            page: 5,
            kind: ItemKind::Text,
            rect: [5.0, 6.0, 7.0, 8.0],
        }],
        structure: true,
        verdict: Verdict::Clean,
        spec: spec(),
    }
}

#[test]
fn a_plan_and_an_apply_round_trip_with_one_encoding() {
    for body in [
        RequestBody::Redact(RedactRequest::Plan {
            doc: 3,
            spec: plan_spec(4),
        }),
        RequestBody::Redact(RedactRequest::Plan {
            doc: 3,
            spec: plan_spec(MAX_MARKS),
        }),
        RequestBody::Redact(RedactRequest::Apply {
            doc: 3,
            plan: u64::MAX - 5,
        }),
    ] {
        let request = Request { id: 9, body };
        let bytes = request.encode();
        let back = Request::decode(&bytes).unwrap();
        assert_eq!(back, request);
        assert_eq!(back.encode(), bytes);
        assert!(!request.carries_secrets());
    }
    for body in [
        ResponseBody::Redact(RedactResponse::Planned(Box::new(planned()))),
        ResponseBody::Redact(RedactResponse::Applied(Applied {
            objects: 3,
            annotations: 2,
            flattened: 1,
            structure: true,
        })),
    ] {
        let response = Response { id: 10, body };
        let bytes = response.encode();
        let back = Response::decode(bytes.clone()).unwrap();
        assert_eq!(back, response);
        assert_eq!(back.encode(), bytes);
    }
}

#[test]
fn a_plan_carries_its_needles_as_a_secret_and_its_frame_is_wiped_when_read() {
    let response = Response {
        id: 10,
        body: ResponseBody::Redact(RedactResponse::Planned(Box::new(planned()))),
    };
    let ResponseBody::Redact(r) = &response.body else {
        unreachable!()
    };
    assert!(r.carries_secrets());
    assert!(is_secret_tag(response.encode().first().copied()));
    let mut out = Vec::new();
    crate::write_response(&mut out, &response).unwrap();
    // The frame on the wire is the encoding (the copy made to write it is overwritten after).
    assert_eq!(&out[4..], response.encode().as_slice());
    // A broken plan frame is refused as well (and its bytes overwritten by the decoder).
    let mut cut = response.encode();
    cut.truncate(cut.len() - 3);
    assert!(Response::decode(cut).is_err());
}

#[test]
fn marks_past_the_cap_or_not_boxes_and_unknown_kinds_are_refused() {
    let request = |spec: PlanSpec| {
        Request {
            id: 1,
            body: RequestBody::Redact(RedactRequest::Plan { doc: 1, spec }),
        }
        .encode()
    };
    // One mark past the cap: the encoder leaves it out, so the count is the cap; a frame that says
    // more is refused.
    let over = request(plan_spec(MAX_MARKS + 1));
    let RequestBody::Redact(RedactRequest::Plan { spec, .. }) =
        Request::decode(&over).unwrap().body
    else {
        unreachable!()
    };
    assert_eq!(spec.marks.len(), MAX_MARKS);
    // No mark at all is not a plan.
    assert!(Request::decode(&request(plan_spec(0))).is_err());
    // A kind of mark, a space or a flag that is not known.
    let good = request(plan_spec(1));
    let kind_at = 1 + 4 + 4 + 4 + 4 + 16;
    for (at, value) in [
        (kind_at, 9u8),
        (kind_at, 3),
        (kind_at, 0),
        (kind_at + 1, 2),
        (good.len() - 1, 12),
        (good.len() - 1, 16),
    ] {
        let mut bad = good.clone();
        bad[at] = value;
        assert!(
            matches!(Request::decode(&bad), Err(ProtocolError::UnknownValue(_))),
            "{at}"
        );
    }
    assert!(!plan_spec(1).marks[0].is_valid() || plan_spec(1).is_valid());
    let mut not_a_box = plan_spec(1);
    not_a_box.marks[0].rect = [5.0, 5.0, 1.0, 9.0];
    assert!(!not_a_box.is_valid());
    assert!(matches!(
        ItemKind::from_u8(0),
        Err(ProtocolError::UnknownValue(0))
    ));
    assert!(matches!(
        Refusal::from_u8(15),
        Err(ProtocolError::UnknownValue(15))
    ));
    // The answers to the redaction marks of another program, each with its own flags.
    for foreign in [
        ForeignRedacts::Keep,
        ForeignRedacts::Apply,
        ForeignRedacts::Remove,
    ] {
        let mut spec = plan_spec(2);
        spec.foreign = foreign;
        spec.clear_shared_fields = true;
        let RequestBody::Redact(RedactRequest::Plan { spec: back, .. }) =
            Request::decode(&request(spec.clone())).unwrap().body
        else {
            unreachable!()
        };
        assert_eq!(back, spec);
    }
    // The kinds of marks: whole objects and partial; the next value is not one.
    assert_eq!(MarkKind::from_u8(1).unwrap(), MarkKind::Objects);
    assert_eq!(MarkKind::from_u8(2).unwrap(), MarkKind::Partial);
    assert!(matches!(
        MarkKind::from_u8(3),
        Err(ProtocolError::UnknownValue(3))
    ));
    assert!(matches!(
        ItemKind::from_u8(11),
        Err(ProtocolError::UnknownValue(11))
    ));
    assert_eq!(ItemKind::Glyphs.name(), "glyphs");
    assert_eq!(ItemKind::Pixels.name(), "pixels");
    // A plan of partial marks goes there and back as it was.
    let partial = plan_spec(3);
    assert_eq!(partial.marks[2].kind, MarkKind::Partial);
    let RequestBody::Redact(RedactRequest::Plan { spec: back, .. }) =
        Request::decode(&request(partial.clone())).unwrap().body
    else {
        unreachable!()
    };
    assert_eq!(back, partial);
    for k in ItemKind::ALL {
        assert!(matches!(ItemKind::from_u8(k as u8), Ok(x) if x == k));
    }
    for r in Refusal::ALL {
        assert!(matches!(Refusal::from_u8(r as u8), Ok(x) if x == r));
    }
}
