//! The picture tools, from the app's side: list the pictures of a page, move or resize one, take
//! one off, and put a JPEG in the place of one.
//!
//! The numbers of a request are checked here before the engine sees them (a number outside what the
//! protocol carries would end the engine instead of being refused), and every answer is checked
//! before it is passed on: a picture the engine describes must be the one that was asked about,
//! with a box that is a box. An engine that breaks a rule is stopped, like in a save.

use partridge_protocol::{
    EditRequest, EditResponse, ErrorCode, ObjectInfo, RequestBody, ResponseBody,
    MAX_EDIT_COORDINATE, MAX_OBJECTS_LISTED, MAX_REPLACE_BYTES, MAX_SAVE_CHUNK,
};

use crate::{ClientError, EngineClient};

fn refuse(message: &str) -> ClientError {
    ClientError::Engine {
        code: ErrorCode::InvalidRequest,
        message: message.into(),
    }
}

fn number_ok(v: f32) -> bool {
    v.is_finite() && v.abs() <= MAX_EDIT_COORDINATE
}

/// A description of a picture that can be shown: a box on the page with its sides in order.
fn described(item: &ObjectInfo) -> bool {
    item.rect.iter().all(|v| number_ok(*v))
        && item.rect[0] <= item.rect[2]
        && item.rect[1] <= item.rect[3]
}

impl EngineClient {
    fn edit_call<T>(
        &self,
        doc: u64,
        what: &str,
        request: impl FnOnce(u32) -> EditRequest,
        pick: impl FnOnce(EditResponse) -> Result<T, EditResponse>,
    ) -> Result<T, ClientError> {
        self.call(
            doc,
            what,
            |doc| RequestBody::Edit(request(doc)),
            |body| match body {
                ResponseBody::Edit(response) => pick(response).map_err(ResponseBody::Edit),
                other => Err(other),
            },
        )
    }

    /// The pictures of a page, in the order of the page.
    pub fn list_objects(&self, doc: u64, page: u32) -> Result<Vec<ObjectInfo>, ClientError> {
        self.edit_call(
            doc,
            "pictures",
            |doc| EditRequest::ListObjects { doc, page },
            |r| match r {
                EditResponse::Objects { items }
                    if items.len() <= MAX_OBJECTS_LISTED
                        && items.iter().all(described)
                        && items.windows(2).all(|w| w[0].index < w[1].index) =>
                {
                    Ok(items)
                }
                other => Err(other),
            },
        )
    }

    /// Moves a picture by `dx` and `dy` points on the page as it is drawn.
    pub fn move_image(
        &self,
        doc: u64,
        page: u32,
        index: u32,
        token: u64,
        dx: f32,
        dy: f32,
    ) -> Result<ObjectInfo, ClientError> {
        if !number_ok(dx) || !number_ok(dy) {
            return Err(refuse("the move is not usable"));
        }
        self.edit_call(
            doc,
            "move a picture",
            |doc| EditRequest::MoveImage {
                doc,
                page,
                index,
                token,
                dx,
                dy,
            },
            |r| match r {
                EditResponse::Changed { item } if item.index == index && described(&item) => {
                    Ok(item)
                }
                other => Err(other),
            },
        )
    }

    /// Puts a picture in a new box, `[left, top, right, bottom]` on the page as it is drawn.
    pub fn resize_image(
        &self,
        doc: u64,
        page: u32,
        index: u32,
        token: u64,
        rect: [f32; 4],
    ) -> Result<ObjectInfo, ClientError> {
        if !rect.iter().all(|v| number_ok(*v)) || rect[0] >= rect[2] || rect[1] >= rect[3] {
            return Err(refuse("the box is not usable"));
        }
        self.edit_call(
            doc,
            "resize a picture",
            |doc| EditRequest::ResizeImage {
                doc,
                page,
                index,
                token,
                rect,
            },
            |r| match r {
                EditResponse::Changed { item } if item.index == index && described(&item) => {
                    Ok(item)
                }
                other => Err(other),
            },
        )
    }

    /// Takes a picture off the page. The answer is the number of the copy of the document before
    /// the change, to go back to it.
    pub fn delete_object(
        &self,
        doc: u64,
        page: u32,
        index: u32,
        token: u64,
    ) -> Result<u32, ClientError> {
        self.edit_call(
            doc,
            "delete a picture",
            |doc| EditRequest::DeleteObject {
                doc,
                page,
                index,
                token,
            },
            |r| match r {
                EditResponse::Removed { snapshot } => Ok(snapshot),
                other => Err(other),
            },
        )
    }

    /// Puts a JPEG in the place of a picture. The bytes go over in pieces; the engine checks the
    /// file before PDFium sees it. The answer is the picture as it is now and the number of the copy
    /// of the document before the change.
    pub fn replace_image(
        &self,
        doc: u64,
        page: u32,
        index: u32,
        token: u64,
        jpeg: &[u8],
    ) -> Result<(ObjectInfo, u32), ClientError> {
        if jpeg.is_empty() || jpeg.len() > MAX_REPLACE_BYTES {
            return Err(refuse("the picture is empty or bigger than 64 MiB"));
        }
        self.edit_call(
            doc,
            "replace a picture",
            |doc| EditRequest::ReplaceImageBegin {
                doc,
                page,
                index,
                token,
                size: jpeg.len() as u32,
            },
            |r| match r {
                EditResponse::ReplaceReady => Ok(()),
                other => Err(other),
            },
        )?;
        let sent = (|| {
            let mut offset = 0usize;
            for piece in jpeg.chunks(MAX_SAVE_CHUNK) {
                let end = offset + piece.len();
                self.edit_call(
                    doc,
                    "replace a picture",
                    |doc| EditRequest::ReplaceImageChunk {
                        doc,
                        offset: offset as u32,
                        data: piece.to_vec(),
                    },
                    |r| match r {
                        EditResponse::ReplaceAck { received } if received as usize == end => Ok(()),
                        other => Err(other),
                    },
                )?;
                offset = end;
            }
            self.edit_call(
                doc,
                "replace a picture",
                |doc| EditRequest::ReplaceImageEnd { doc },
                |r| match r {
                    EditResponse::Replaced { item, snapshot }
                        if item.index == index && described(&item) =>
                    {
                        Ok((item, snapshot))
                    }
                    other => Err(other),
                },
            )
        })();
        if sent.is_err() {
            // Whatever the engine gathered is let go of; a document that is gone is no matter.
            let _ = self.edit_call(
                doc,
                "replace a picture",
                |doc| EditRequest::ReplaceImageAbort { doc },
                |r| match r {
                    EditResponse::ReplaceReady => Ok(()),
                    other => Err(other),
                },
            );
        }
        sent
    }
}

// The longest list of pictures the engine may answer with fits what a client takes from an engine
// that was asked for nothing big (see `IDLE_LIMIT`): 39 bytes of a picture and a header.
const _: () = assert!(MAX_OBJECTS_LISTED * 39 + 64 <= crate::IDLE_LIMIT);
