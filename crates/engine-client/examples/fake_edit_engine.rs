//! A stand-in for the engine that misbehaves on purpose in the picture tools, for the tests of the
//! client. Usage: `fake_edit_engine <mode>`. Every mode answers `Hello` and `Open` correctly. The
//! picture tools answer as a good engine would (two pictures on every page, a replacement that is
//! taken in pieces) unless the mode says otherwise:
//!
//! - `good`: as above.
//! - `wrong-kind`: every picture tool answers with `Closed`.
//! - `bad-rect`: a picture has a box of NaN.
//! - `inverted`: a picture has a box whose sides are the wrong way round.
//! - `unordered`: the list of pictures is not in the order of the page.
//! - `wrong-picture`: a move or a resize answers with another picture than the one asked for.
//! - `ack-wrong`: a piece is acknowledged with another number of bytes than was sent.
//! - `hang`: a picture tool never answers.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::{self, BufReader, BufWriter};

use partridge_protocol::{
    object_ability, read_frame, write_response, EditRequest, EditResponse, ErrorCode, ImageFormat,
    ObjectInfo, ObjectKind, PageSize, Request, RequestBody, Response, ResponseBody,
    PROTOCOL_VERSION,
};

fn picture(index: u32, mode: &str) -> ObjectInfo {
    let mut rect = [10.0 + index as f32, 20.0, 110.0 + index as f32, 120.0];
    if mode == "bad-rect" {
        rect[2] = f32::NAN;
    }
    if mode == "inverted" {
        rect = [110.0, 120.0, 10.0, 20.0];
    }
    ObjectInfo {
        index,
        kind: ObjectKind::Image,
        token: 1000 + u64::from(index),
        rect,
        pixels: [2, 2],
        format: ImageFormat::Flate,
        abilities: object_ability::ALL,
    }
}

fn main() {
    let mut words = Vec::new();
    let mut raw = std::env::args().skip(1);
    while let Some(word) = raw.next() {
        if word == "--document" || word == "--memory-limit" {
            raw.next();
        } else {
            words.push(word);
        }
    }
    let mode = words.into_iter().next().unwrap_or_else(|| "good".into());
    let mut input = BufReader::new(io::stdin().lock());
    let mut output = BufWriter::new(io::stdout().lock());
    let mut received = 0u32;
    let reply = |out: &mut BufWriter<io::StdoutLock>, id: u32, body: ResponseBody| {
        let _ = write_response(out, &Response { id, body });
    };
    while let Ok(Some(frame)) = read_frame(&mut input) {
        let Ok(request) = Request::decode(&frame) else {
            return;
        };
        let id = request.id;
        match request.body {
            RequestBody::Hello { .. } => reply(
                &mut output,
                id,
                ResponseBody::Hello {
                    protocol_version: PROTOCOL_VERSION,
                    engine_version: "fake".into(),
                    pdfium_version: "fake".into(),
                    sandbox: "fake".into(),
                },
            ),
            RequestBody::Open { .. } => reply(
                &mut output,
                id,
                ResponseBody::Opened {
                    doc: 1,
                    pages: vec![
                        PageSize {
                            width: 612.0,
                            height: 792.0
                        };
                        2
                    ],
                },
            ),
            RequestBody::Close { .. } => reply(&mut output, id, ResponseBody::Closed),
            RequestBody::Edit(op) => {
                if mode == "wrong-kind" {
                    reply(&mut output, id, ResponseBody::Closed);
                    continue;
                }
                if mode == "hang" {
                    std::thread::sleep(std::time::Duration::from_secs(3600));
                }
                let body = match op {
                    EditRequest::ListObjects { page, .. } => {
                        if page > 1 {
                            ResponseBody::Error {
                                code: ErrorCode::PageOutOfRange,
                                message: "no such page".into(),
                            }
                        } else {
                            let mut items = vec![picture(1, &mode), picture(3, &mode)];
                            if mode == "unordered" {
                                items.reverse();
                            }
                            ResponseBody::Edit(EditResponse::Objects { items })
                        }
                    }
                    EditRequest::MoveImage { index, .. }
                    | EditRequest::ResizeImage { index, .. } => {
                        let shown = if mode == "wrong-picture" {
                            index + 1
                        } else {
                            index
                        };
                        ResponseBody::Edit(EditResponse::Changed {
                            item: picture(shown, &mode),
                        })
                    }
                    EditRequest::DeleteObject { .. } => {
                        ResponseBody::Edit(EditResponse::Removed { snapshot: 5 })
                    }
                    EditRequest::ReplaceImageBegin { .. } => {
                        received = 0;
                        ResponseBody::Edit(EditResponse::ReplaceReady)
                    }
                    EditRequest::ReplaceImageChunk { data, .. } => {
                        received += data.len() as u32;
                        let shown = if mode == "ack-wrong" {
                            received + 1
                        } else {
                            received
                        };
                        ResponseBody::Edit(EditResponse::ReplaceAck { received: shown })
                    }
                    EditRequest::ReplaceImageEnd { .. } => {
                        ResponseBody::Edit(EditResponse::Replaced {
                            item: picture(1, &mode),
                            snapshot: 6,
                        })
                    }
                    EditRequest::ReplaceImageAbort { .. } => {
                        ResponseBody::Edit(EditResponse::ReplaceReady)
                    }
                };
                reply(&mut output, id, body);
            }
            _ => reply(
                &mut output,
                id,
                ResponseBody::Error {
                    code: ErrorCode::InvalidRequest,
                    message: "not part of this stand-in".into(),
                },
            ),
        }
    }
}
