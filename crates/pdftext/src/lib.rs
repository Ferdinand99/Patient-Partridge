//! Reading PDF the way the redaction checks need it: objects and their cross-reference data
//! (`pdfobj`), streams and their filters (`carve`), the operators of content (`content`, `ops`),
//! fonts (`fonts`: ToUnicode, the simple encodings, `/Differences` and glyph names, CID fonts) and
//! the text a content stream shows through them (`textdec`), what each stream of a file is
//! (`roles`), the canonical profile of the files the redaction engine writes (`canon`), and the
//! form in which texts are compared (`fold`: NFKC, case folding, invisible characters).
//!
//! It is shared by the redaction verifier (`tools/redaction-verify`, a test and CI tool) and the
//! engine's self-check (`partridge_engine::selfcheck`), so that both read text alike. Pure Rust,
//! no I/O, no network: everything works on bytes in memory.

pub mod canon;
pub mod carve;
pub mod classify;
pub mod content;
pub mod find;
pub mod fold;
pub mod fonts;
pub mod form;
pub mod ops;
pub mod pdfobj;
pub mod roles;
pub mod shapes;
pub mod strings;
pub mod textdec;
