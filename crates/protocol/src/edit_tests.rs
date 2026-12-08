//! Tests of the messages of the picture tools: round trips, every cap at the cap and one past it,
//! and numbers that are not numbers.

use crate::edit::*;
use crate::{
    ErrorCode, ProtocolError, Request, RequestBody, Response, ResponseBody, MAX_SAVE_CHUNK,
};

fn info(index: u32) -> ObjectInfo {
    ObjectInfo {
        index,
        kind: ObjectKind::Image,
        token: 0x0123_4567_89ab_cdef ^ u64::from(index),
        rect: [10.5, 20.25, 110.5, 220.25],
        pixels: [640, 480],
        format: ImageFormat::Jpeg,
        abilities: object_ability::ALL,
    }
}

fn requests() -> Vec<EditRequest> {
    vec![
        EditRequest::ListObjects { doc: 1, page: 3 },
        EditRequest::MoveImage {
            doc: 1,
            page: 3,
            index: 7,
            token: u64::MAX,
            dx: -12.5,
            dy: 40.0,
        },
        EditRequest::ResizeImage {
            doc: 1,
            page: 3,
            index: 7,
            token: 5,
            rect: [1.0, 2.0, 301.0, 202.0],
        },
        EditRequest::DeleteObject {
            doc: 1,
            page: 0,
            index: 0,
            token: 0,
        },
        EditRequest::ReplaceImageBegin {
            doc: 1,
            page: 3,
            index: 7,
            token: 5,
            size: 123_456,
        },
        EditRequest::ReplaceImageChunk {
            doc: 1,
            offset: 1024,
            data: (0..=255).collect(),
        },
        EditRequest::ReplaceImageEnd { doc: 1 },
        EditRequest::ReplaceImageAbort { doc: 1 },
    ]
}

fn responses() -> Vec<EditResponse> {
    vec![
        EditResponse::Objects { items: vec![] },
        EditResponse::Objects {
            items: vec![info(0), info(4), info(9)],
        },
        EditResponse::Changed { item: info(2) },
        EditResponse::Removed { snapshot: 8 },
        EditResponse::Replaced {
            item: info(3),
            snapshot: 9,
        },
        EditResponse::ReplaceReady,
        EditResponse::ReplaceAck { received: 4096 },
    ]
}

fn request(body: EditRequest) -> Request {
    Request {
        id: 7,
        body: RequestBody::Edit(body),
    }
}

fn response(body: EditResponse) -> Response {
    Response {
        id: 9,
        body: ResponseBody::Edit(body),
    }
}

#[test]
fn every_request_round_trips_and_has_one_encoding() {
    for body in requests() {
        let r = request(body);
        let bytes = r.encode();
        let back = Request::decode(&bytes).unwrap();
        assert_eq!(back, r);
        assert_eq!(back.encode(), bytes);
    }
}

#[test]
fn every_response_round_trips_and_has_one_encoding() {
    for body in responses() {
        let r = response(body);
        let bytes = r.encode();
        let back = Response::decode(bytes.clone()).unwrap();
        assert_eq!(back, r);
        assert_eq!(back.encode(), bytes);
    }
}

#[test]
fn the_tags_are_the_ones_of_the_module_and_nobody_elses() {
    for body in requests() {
        let tag = request(body).encode()[0];
        assert!((FIRST_REQUEST_TAG..=LAST_REQUEST_TAG).contains(&tag));
    }
    for body in responses() {
        let tag = response(body).encode()[0];
        assert!((FIRST_RESPONSE_TAG..=LAST_RESPONSE_TAG).contains(&tag));
    }
    // A tag in the range that no message uses is refused, not guessed at.
    let mut bytes = request(EditRequest::ReplaceImageEnd { doc: 1 }).encode();
    bytes[0] = LAST_REQUEST_TAG + 1;
    assert!(matches!(
        Request::decode(&bytes),
        Err(ProtocolError::UnknownTag(_))
    ));
}

#[test]
fn a_request_with_bytes_after_it_is_refused() {
    let mut bytes = request(EditRequest::ListObjects { doc: 1, page: 0 }).encode();
    bytes.push(0);
    assert!(matches!(
        Request::decode(&bytes),
        Err(ProtocolError::TrailingBytes(1))
    ));
}

#[test]
fn a_cut_request_is_refused_at_every_length() {
    for body in requests() {
        let bytes = request(body).encode();
        for cut in 0..bytes.len() {
            assert!(Request::decode(&bytes[..cut]).is_err(), "cut at {cut}");
        }
    }
}

#[test]
fn numbers_that_are_not_numbers_are_refused() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 2.0e6, -2.0e6] {
        let moved = request(EditRequest::MoveImage {
            doc: 1,
            page: 0,
            index: 0,
            token: 1,
            dx: bad,
            dy: 0.0,
        });
        assert!(Request::decode(&moved.encode()).is_err(), "dx {bad}");
        let resized = request(EditRequest::ResizeImage {
            doc: 1,
            page: 0,
            index: 0,
            token: 1,
            rect: [0.0, 0.0, bad, 10.0],
        });
        assert!(Request::decode(&resized.encode()).is_err(), "rect {bad}");
    }
    // The cap itself is a number.
    let edge = request(EditRequest::MoveImage {
        doc: 1,
        page: 0,
        index: 0,
        token: 1,
        dx: MAX_EDIT_COORDINATE,
        dy: -MAX_EDIT_COORDINATE,
    });
    assert_eq!(Request::decode(&edge.encode()).unwrap(), edge);
}

#[test]
fn the_size_of_a_replacement_is_capped() {
    let at_cap = request(EditRequest::ReplaceImageBegin {
        doc: 1,
        page: 0,
        index: 0,
        token: 1,
        size: MAX_REPLACE_BYTES as u32,
    });
    assert_eq!(Request::decode(&at_cap.encode()).unwrap(), at_cap);
    let over = request(EditRequest::ReplaceImageBegin {
        doc: 1,
        page: 0,
        index: 0,
        token: 1,
        size: MAX_REPLACE_BYTES as u32 + 1,
    });
    assert!(matches!(
        Request::decode(&over.encode()),
        Err(ProtocolError::InvalidLength)
    ));
}

#[test]
fn a_piece_is_at_most_one_chunk_and_never_more_than_it_says() {
    let full = request(EditRequest::ReplaceImageChunk {
        doc: 1,
        offset: 0,
        data: vec![7; MAX_SAVE_CHUNK],
    });
    assert_eq!(Request::decode(&full.encode()).unwrap(), full);
    // The encoder cuts a longer piece, so a request that is too long is never sent whole.
    let long = request(EditRequest::ReplaceImageChunk {
        doc: 1,
        offset: 0,
        data: vec![7; MAX_SAVE_CHUNK + 1],
    });
    let RequestBody::Edit(EditRequest::ReplaceImageChunk { data, .. }) =
        Request::decode(&long.encode()).unwrap().body
    else {
        unreachable!()
    };
    assert_eq!(data.len(), MAX_SAVE_CHUNK);
    // A decoder given a length past the cap refuses it before it reads that many bytes.
    let mut bytes = request(EditRequest::ReplaceImageChunk {
        doc: 1,
        offset: 0,
        data: vec![1, 2, 3],
    })
    .encode();
    // Tag, id, doc, offset, then the length.
    let at = 1 + 4 + 4 + 4;
    bytes[at..at + 4].copy_from_slice(&(MAX_SAVE_CHUNK as u32 + 1).to_le_bytes());
    assert!(matches!(
        Request::decode(&bytes),
        Err(ProtocolError::InvalidLength)
    ));
    // A length that says more than is there is cut short.
    bytes[at..at + 4].copy_from_slice(&10u32.to_le_bytes());
    assert!(matches!(
        Request::decode(&bytes),
        Err(ProtocolError::Truncated)
    ));
}

#[test]
fn a_list_of_pictures_is_capped_on_both_sides() {
    let at_cap: Vec<ObjectInfo> = (0..MAX_OBJECTS_LISTED as u32).map(info).collect();
    let r = response(EditResponse::Objects { items: at_cap });
    assert_eq!(Response::decode(r.encode()).unwrap(), r);
    // The encoder cuts a longer list to the cap.
    let over: Vec<ObjectInfo> = (0..MAX_OBJECTS_LISTED as u32 + 5).map(info).collect();
    let ResponseBody::Edit(EditResponse::Objects { items }) =
        Response::decode(response(EditResponse::Objects { items: over }).encode())
            .unwrap()
            .body
    else {
        unreachable!()
    };
    assert_eq!(items.len(), MAX_OBJECTS_LISTED);
    // A decoder given a count past the cap refuses it before it reserves anything.
    let mut bytes = response(EditResponse::Objects { items: vec![] }).encode();
    let at = 1 + 4;
    bytes[at..at + 4].copy_from_slice(&(MAX_OBJECTS_LISTED as u32 + 1).to_le_bytes());
    assert!(matches!(
        Response::decode(bytes.clone()),
        Err(ProtocolError::InvalidLength)
    ));
    // A count that the bytes behind it cannot hold is cut short.
    bytes[at..at + 4].copy_from_slice(&3u32.to_le_bytes());
    assert!(matches!(
        Response::decode(bytes),
        Err(ProtocolError::Truncated)
    ));
}

#[test]
fn a_picture_with_an_unknown_kind_format_or_ability_is_refused() {
    let good = response(EditResponse::Changed { item: info(1) }).encode();
    // Tag, id, index, then the kind.
    let kind = 1 + 4 + 4;
    let mut bytes = good.clone();
    bytes[kind] = 0;
    assert!(Response::decode(bytes).is_err());
    // The format is the byte before the abilities, the last two bytes of the picture.
    let mut bytes = good.clone();
    let format = bytes.len() - 2;
    bytes[format] = 9;
    assert!(Response::decode(bytes).is_err());
    let mut bytes = good;
    let last = bytes.len() - 1;
    bytes[last] = 0x80;
    assert!(Response::decode(bytes).is_err());
}

#[test]
fn the_error_codes_of_the_picture_tools_have_names() {
    for code in [ErrorCode::EditStale, ErrorCode::EditRefused] {
        assert_eq!(ErrorCode::from_u8(code as u8), Some(code));
        assert!(code.name().starts_with("edit_"));
    }
}
