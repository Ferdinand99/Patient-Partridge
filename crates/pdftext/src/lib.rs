//! Reading PDF the way the redaction checks need it: objects and their cross-reference data
//! (`pdfobj`), streams and their filters (`carve`), the operators of content (`content`, `ops`),
//! fonts (`fonts`: ToUnicode, the simple encodings, `/Differences` and glyph names, CID fonts) and
//! the text a content stream shows through them (`textdec`), and the form in which texts are
//! compared (`fold`: NFKC, case folding, invisible characters).
//!
//! It is shared by the redaction verifier (`tools/redaction-verify`, a test and CI tool) and the
//! engine's self-check (`partridge_engine::selfcheck`), so that both read text alike. Pure Rust,
//! no I/O, no network: everything works on bytes in memory.

pub mod carve;
pub mod content;
pub mod find;
pub mod fold;
pub mod fonts;
pub mod ops;
pub mod pdfobj;
pub mod strings;
pub mod textdec;
