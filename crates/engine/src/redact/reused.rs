//! What the result of a plan still draws elsewhere of what it took out under the regions: a form
//! object or an image that other placements draw too (on other pages, or twice on the same page),
//! the same text elsewhere. A region says what goes: the placement it meets goes whole, and the
//! others stay, as they were not marked. Such a needle is no needle of the whole file (it is still
//! drawn where it was not marked), and the plan names the pages that still show it ("used also on
//! page ..."), so that the person can mark it there too.

use std::collections::BTreeSet;

use partridge_protocol::{Needle, NeedleKind, MAX_REPORT_PAGES};
use pdfium_render::prelude::*;

use crate::edit::image::RawPage;
use crate::selfcheck::bytes::fold;

/// For each needle, whether a page of `document` still shows it (its text holds the text of the
/// needle, or it draws an image whose stored data has the hash), and the pages (from 0) that do.
pub(crate) fn shown(document: &PdfDocument<'_>, needles: &[Needle]) -> (Vec<bool>, Vec<u32>) {
    let texts: Vec<Option<String>> = needles
        .iter()
        .map(|n| {
            n.as_text()
                .filter(|_| n.kind.is_text())
                .map(fold)
                .filter(|t| !t.is_empty())
        })
        .collect();
    let wants_images = needles.iter().any(|n| n.kind == NeedleKind::ImageSha256);
    let mut found = vec![false; needles.len()];
    let mut pages = Vec::new();
    for (i, page) in document.pages().iter().enumerate() {
        let text = crate::text::page_chars(&page, false)
            .map(|chars| fold(&chars.iter().map(|c| c.ch).collect::<String>()))
            .unwrap_or_default();
        let images: BTreeSet<[u8; 32]> = if wants_images {
            RawPage::load(document, i as u32)
                .map(|raw| super::objects::image_hashes(&raw).into_iter().collect())
                .unwrap_or_default()
        } else {
            BTreeSet::new()
        };
        let mut here = false;
        for (k, n) in needles.iter().enumerate() {
            let hit = match &texts[k] {
                Some(t) => text.contains(t.as_str()),
                None => {
                    n.kind == NeedleKind::ImageSha256
                        && <[u8; 32]>::try_from(n.bytes.as_slice())
                            .is_ok_and(|h| images.contains(&h))
                }
            };
            if hit {
                found[k] = true;
                here = true;
            }
        }
        if here && pages.len() < MAX_REPORT_PAGES {
            pages.push(i as u32);
        }
    }
    (found, pages)
}
