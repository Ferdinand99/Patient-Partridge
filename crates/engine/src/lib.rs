//! The Patient Partridge PDF engine.
//!
//! This is the only code that parses PDF files. It runs as its own process (`partridge-engine`),
//! so a PDF that crashes or hangs the parser cannot take the app down with it. It talks to the
//! app over standard input and output (see `partridge-protocol`) and has no network code.
//!
//! PDF JavaScript is off for three reasons that each hold on their own: the PDFium build we ship
//! has no JavaScript engine (it is not the "V8" variant), the form environment is created without
//! a JavaScript platform, and this crate never calls the document or page action functions.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use partridge_protocol::{
    ErrorCode, FontScript, FormKind, PageSize, Request, RequestBody, Response, ResponseBody,
    MAX_RENDER_PIXELS, MAX_RENDER_SIDE, MAX_SAVE_BYTES, MAX_SAVE_CHUNK, PROTOCOL_VERSION,
};
use pdfium_render::prelude::*;
use source::{GuardedReader, PinRefusal, SourceFile, SourceGuard};

pub mod annots;
pub mod author;
pub mod changecheck;
pub mod edit;
pub mod flatten;
pub mod fonts;
pub mod form_actions;
pub mod forms;
pub mod metadata;
pub mod pages;
pub mod pagetree;
pub mod redact;
pub mod save;
pub mod scrub;
pub mod selfcheck;
pub mod sigcheck;
pub mod sigmark;
pub mod signatures;
pub mod signing;
pub mod signlook;
pub mod signprep;
pub mod source;
pub mod startup;
mod sysfontinfo;
pub mod text;

// The sandbox, the memory limit and the clean start-up live in a crate of their own, because the
// signer uses them too.
#[cfg(unix)]
pub use partridge_sandbox::fds;
pub use partridge_sandbox::{limits, sandbox, stdio};

/// Command line of the engine.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Args {
    /// Folder that holds the PDFium library. The engine never searches anywhere else.
    pub pdfium_dir: Option<PathBuf>,
    /// Folder with fonts to read into memory before the sandbox is applied. Defaults to `fonts`
    /// inside the PDFium folder.
    pub fonts_dir: Option<PathBuf>,
    /// The document the app handed over: a descriptor number on Unix, a handle value on Windows.
    pub document: Option<u64>,
    /// Memory limit in bytes. Defaults to [`limits::MEMORY_LIMIT_BYTES`].
    pub memory_limit: Option<u64>,
    /// System fonts the app handed over, one for a script: a descriptor number on Unix, a handle
    /// value on Windows.
    pub fonts: Vec<(FontScript, u64)>,
}

/// Reads the engine's command line (without the program name).
pub fn parse_args<I: IntoIterator<Item = OsString>>(args: I) -> Result<Args, String> {
    let mut out = Args::default();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        if arg == "--pdfium-dir" {
            let value = it.next().ok_or("--pdfium-dir needs a folder")?;
            out.pdfium_dir = Some(PathBuf::from(value));
        } else if arg == "--fonts-dir" {
            let value = it.next().ok_or("--fonts-dir needs a folder")?;
            out.fonts_dir = Some(PathBuf::from(value));
        } else if arg == "--document" {
            out.document = Some(number(it.next(), "--document")?);
        } else if arg == "--font" {
            let value = it.next().ok_or("--font needs script=number")?;
            let text = value.to_string_lossy();
            let (name, number) = text.split_once('=').ok_or("--font needs script=number")?;
            let script = FontScript::from_name(name).ok_or("--font names an unknown script")?;
            let number = number.parse().map_err(|_| "--font needs a number")?;
            out.fonts.push((script, number));
        } else if arg == "--memory-limit" {
            out.memory_limit = Some(number(it.next(), "--memory-limit")?);
        } else {
            return Err(format!("unknown argument {}", arg.to_string_lossy()));
        }
    }
    Ok(out)
}

fn number(value: Option<OsString>, name: &str) -> Result<u64, String> {
    value
        .and_then(|v| v.to_str().and_then(|s| s.parse().ok()))
        .ok_or_else(|| format!("{name} needs a number"))
}

/// Reads the build number out of the `VERSION` file that ships with the PDFium binaries.
pub fn parse_pdfium_version(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("BUILD="))
        .map(|build| format!("PDFium {}", build.trim()))
}

/// Checks the size of a requested bitmap against the limits.
pub fn check_render_size(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("bitmap size must not be zero".into());
    }
    if width > MAX_RENDER_SIDE || height > MAX_RENDER_SIDE {
        return Err(format!(
            "bitmap side is larger than {MAX_RENDER_SIDE} pixels"
        ));
    }
    if (width as u64) * (height as u64) > MAX_RENDER_PIXELS {
        return Err(format!("bitmap is larger than {MAX_RENDER_PIXELS} pixels"));
    }
    Ok(())
}

/// Largest page side PDF allows, in points (200 inches).
const MAX_PAGE_SIDE: f32 = 14_400.0;

/// A page size that can be laid out: finite and positive and not above the PDF limit. A size that
/// is broken becomes a Letter page, a size that is too big is cut to the limit.
fn sane_size(width: f32, height: f32) -> PageSize {
    if width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0 {
        PageSize {
            width: width.min(MAX_PAGE_SIDE),
            height: height.min(MAX_PAGE_SIDE),
        }
    } else {
        PageSize {
            width: 612.0,
            height: 792.0,
        }
    }
}

type Failure = (ErrorCode, String);

fn fail<T>(code: ErrorCode, message: impl Into<String>) -> Result<T, Failure> {
    Err((code, message.into()))
}

/// Overwrites a string with zeros, so that what it held does not stay in memory.
fn wipe(text: &mut str) {
    // SAFETY: the bytes are overwritten in place with zeros, which are valid text, and the writes
    // are volatile so that they are not removed.
    unsafe {
        for byte in text.as_bytes_mut() {
            std::ptr::write_volatile(byte, 0);
        }
    }
}

/// True for a request that can change an open document (or hands out a copy of it), so that what the
/// form designer kept of its written-out form is out of date after it. The designer's own requests
/// look after their cache themselves.
fn changes_the_document(body: &RequestBody) -> bool {
    !matches!(
        body,
        RequestBody::Hello { .. }
            | RequestBody::Render { .. }
            | RequestBody::Outline { .. }
            | RequestBody::PageText { .. }
            | RequestBody::PageLinks { .. }
            | RequestBody::Search { .. }
            | RequestBody::FontReport
            | RequestBody::DocInfo { .. }
            | RequestBody::PinState { .. }
            | RequestBody::Fingerprint { .. }
            | RequestBody::Signatures { .. }
            | RequestBody::SaveBegin { .. }
            | RequestBody::SaveChunk { .. }
            | RequestBody::SaveEnd { .. }
            | RequestBody::FormInfo { .. }
            | RequestBody::ListFormFields { .. }
            | RequestBody::ListAnnots { .. }
            | RequestBody::Author(_)
            | RequestBody::Edit(partridge_protocol::EditRequest::ListObjects { .. })
            | RequestBody::Redact(
                partridge_protocol::RedactRequest::Check { .. }
                    | partridge_protocol::RedactRequest::Survey { .. }
                    | partridge_protocol::RedactRequest::Plan { .. }
            )
    )
}

/// True for a request that can change an open document: [`changes_the_document`], and the changes
/// of the form designer, which look after the designer's own cache but change the document all the
/// same. A plan of a redaction made before such a request is stale.
fn changes_a_document(body: &RequestBody) -> bool {
    changes_the_document(body)
        || matches!(
            body,
            RequestBody::Author(partridge_protocol::AuthorRequest::Apply { .. })
        )
}

/// The answer of one fill (see `Engine::fill_once`).
enum Filled {
    Done(ResponseBody),
    /// The description kept from the last fill was not the document any more; the fill was taken
    /// back from its copy and is to be made again.
    Stale,
}

/// True for a request after which the description of a document taken by its last fill still
/// describes it: reads that do not write into the document's objects, and fills, which look after
/// the description themselves. Anything else (an annotation, a page tool, the designer, a list of
/// annotations, which may write an appearance) drops the descriptions. Drawing a page may write an
/// appearance too; a description that went stale that way is caught (see `Engine::put_form_back`).
fn keeps_fill_snapshots(body: &RequestBody) -> bool {
    matches!(
        body,
        RequestBody::Hello { .. }
            | RequestBody::Render { .. }
            | RequestBody::Outline { .. }
            | RequestBody::PageText { .. }
            | RequestBody::PageLinks { .. }
            | RequestBody::Search { .. }
            | RequestBody::FontReport
            | RequestBody::DocInfo { .. }
            | RequestBody::PinState { .. }
            | RequestBody::Fingerprint { .. }
            | RequestBody::SaveBegin { .. }
            | RequestBody::SaveChunk { .. }
            | RequestBody::SaveEnd { .. }
            | RequestBody::FormInfo { .. }
            | RequestBody::ListFormFields { .. }
            | RequestBody::SetFormField { .. }
            | RequestBody::Redact(
                partridge_protocol::RedactRequest::Check { .. }
                    | partridge_protocol::RedactRequest::Survey { .. }
                    | partridge_protocol::RedactRequest::Plan { .. }
            )
    )
}

/// True for a request that changes the document itself (not one that hands out a copy of it):
/// before the first of them the file is pinned in memory (see the `source` module), so that the
/// work of the user can always be saved whatever happens to the file on the disk afterwards.
/// Listed by name, so that a new kind of request is not taken for a read by mistake: the test
/// `every_request_that_changes_a_document_pins_the_file` names them all.
fn pins_the_file(body: &RequestBody) -> bool {
    use partridge_protocol::{AuthorRequest, PagesRequest};
    match body {
        RequestBody::SetFormField { .. }
        | RequestBody::AddMarkup { .. }
        | RequestBody::AddNote { .. }
        | RequestBody::AddInk { .. }
        | RequestBody::AddStamp { .. }
        | RequestBody::AddSignature { .. }
        | RequestBody::PlaceSignature { .. }
        | RequestBody::UpdateAnnot { .. }
        | RequestBody::RemoveAnnot { .. }
        | RequestBody::RestoreAnnot { .. }
        | RequestBody::Author(AuthorRequest::Apply { .. })
        | RequestBody::Edit(
            partridge_protocol::EditRequest::MoveImage { .. }
            | partridge_protocol::EditRequest::ResizeImage { .. }
            | partridge_protocol::EditRequest::DeleteObject { .. }
            | partridge_protocol::EditRequest::ReplaceImageBegin { .. }
            | partridge_protocol::EditRequest::ReplaceImageEnd { .. },
        )
        | RequestBody::Redact(
            partridge_protocol::RedactRequest::Scrub { .. }
            | partridge_protocol::RedactRequest::Flatten { .. }
            | partridge_protocol::RedactRequest::Apply { .. },
        ) => true,
        RequestBody::Pages(request) => matches!(
            request,
            PagesRequest::Delete { .. }
                | PagesRequest::Reorder { .. }
                | PagesRequest::Rotate { .. }
                | PagesRequest::Crop { .. }
                | PagesRequest::SetBoxes { .. }
                | PagesRequest::InsertBlank { .. }
                | PagesRequest::Restore { .. }
                | PagesRequest::ImportEnd { .. }
        ),
        _ => false,
    }
}

/// The engine state: the loaded PDFium library and the documents that are open.
pub struct Engine {
    pdfium: Result<&'static Pdfium, String>,
    pdfium_version: String,
    /// The form environment of a document, made when the first form request for it comes. It is
    /// listed before `docs` because it must be closed before the document it belongs to.
    forms: HashMap<u32, forms::FormEnv>,
    docs: HashMap<u32, PdfDocument<'static>>,
    /// The serialised form of a document between `SaveBegin` and `SaveEnd`.
    saves: HashMap<u32, Vec<u8>>,
    /// What the page tools keep for each document (copies for taking a change back, a document
    /// being handed over to be inserted).
    tools: HashMap<u32, pages::PageTools>,
    /// The passwords the documents were opened with, to load copies of them (also when a document
    /// is saved).
    passwords: HashMap<u32, pages::Secret>,
    /// What the engine knows of the annotations of each document (their ids, and how to put back
    /// what it removed).
    annots: HashMap<u32, annots::DocAnnots>,
    /// The document as PDFium last wrote it out, for the form designer to read: writing out is the
    /// slow part. Gone as soon as anything but the designer's reads could have changed the document.
    author_bytes: HashMap<u32, Vec<u8>>,
    next_doc: u32,
    /// The one document the app handed over. `Open` takes it.
    document: Option<Box<dyn SourceFile>>,
    /// The file the open document is read from, watched (see the `source` module).
    source: Option<Arc<Mutex<SourceGuard>>>,
    /// The sandbox layers in force, as reported in the greeting. Empty when there is none.
    sandbox: String,
    /// When set, every request fails with this error and the engine reads nothing.
    refusal: Option<Failure>,
    /// The scripts for which PDFium asked for a font and the engine had none to give.
    missed_fonts: Arc<AtomicU8>,
    /// The certificates a signer may lead to for a signature to be called trusted (see `sigcheck`).
    trust: sigcheck::TrustList,
    /// True once a report on the signatures of the document was handed out. From then on a read of
    /// the file that finds other bytes than the ones that were checked is refused (see
    /// [`Engine::refuse_if_changed`]).
    verdict_given: bool,
    /// The largest file the engine pins in memory at the first change (see the `source` module).
    pin_limit: u64,
    /// The documents in which a change did more than it was asked to and could not be taken back
    /// (see `fill_field`): they take no more of those changes, and may be written to a new file but
    /// not over the original (`DocInfo` says `unexpected`).
    unexpected: HashSet<u32>,
    /// The description of a document after its last fill (see `fill_once`): dropped by any request
    /// that may change the document other than a fill (see `keeps_fill_snapshots`).
    fill_snapshots: HashMap<u32, changecheck::Snapshot>,
    /// The places a scrub took out of each document: every save of it is written by the scrub's
    /// writer with them taken out again (see the `scrub` module), whatever changed since.
    scrubs: HashMap<u32, partridge_protocol::ScrubSet>,
    /// The JPEG of a picture tool that is on its way for each document (see the `edit` module).
    edit_uploads: edit::Uploads,
    /// The last plan of a redaction of each document, until anything changes the document (see the
    /// `redact` module).
    redact_plans: HashMap<u32, redact::Stored>,
    /// How many plans were made: part of the id of each.
    redact_ids: u32,
    /// The change counter: every request that changes a document (any document, the form designer's
    /// changes too) adds one before it runs, and an apply of a redaction adds one after it. A plan
    /// keeps the count it was made at, and `Apply` refuses it when the count moved since (see
    /// [`changes_a_document`]).
    changes: u64,
    /// Test builds only: the next rollback of a fill puts back a copy that lost an annotation.
    #[cfg(debug_assertions)]
    spoil_rollback: bool,
    /// Test builds only: how many fills used the description kept from the fill before them.
    #[cfg(debug_assertions)]
    fill_reuses: u32,
    /// Test builds only: the next flatten does not fill the boxes it is to burn (its check must
    /// then refuse it).
    #[cfg(debug_assertions)]
    skip_burn: bool,
}

impl Engine {
    /// Loads PDFium from `pdfium_dir`. When that fails the engine still starts and answers every
    /// request with an `EngineUnavailable` error, so the app can tell the user what is wrong.
    pub fn new(pdfium_dir: &Path) -> Engine {
        Engine::with_fonts(pdfium_dir, &pdfium_dir.join("fonts"))
    }

    /// As [`Engine::new`], with the folder to read fonts from. Everything the engine will need
    /// later is loaded here, because after the sandbox is applied it cannot open files: the library,
    /// the fonts, and the code paths of PDFium that are first used when a page is drawn.
    pub fn with_fonts(pdfium_dir: &Path, fonts_dir: &Path) -> Engine {
        Engine::with_system_fonts(pdfium_dir, fonts_dir, Vec::new())
    }

    /// As [`Engine::with_fonts`], with the system fonts the app handed over (one file for a
    /// script). They are read only when a page needs that script, through the handles.
    pub fn with_system_fonts(
        pdfium_dir: &Path,
        fonts_dir: &Path,
        system_fonts: Vec<(FontScript, File)>,
    ) -> Engine {
        let version = std::fs::read_to_string(pdfium_dir.join("VERSION"))
            .ok()
            .and_then(|text| parse_pdfium_version(&text))
            .unwrap_or_else(|| "PDFium".to_string());
        let loaded = load_pdfium(pdfium_dir, fonts_dir, system_fonts);
        let (pdfium, missed) = match loaded {
            Ok((pdfium, missed)) => {
                warm_up(pdfium);
                sigcheck::warm_up();
                (Ok(pdfium), missed)
            }
            Err(message) => (Err(message), Arc::new(AtomicU8::new(0))),
        };
        Engine {
            missed_fonts: missed,
            pdfium,
            pdfium_version: version,
            forms: HashMap::new(),
            docs: HashMap::new(),
            saves: HashMap::new(),
            tools: HashMap::new(),
            passwords: HashMap::new(),
            annots: HashMap::new(),
            author_bytes: HashMap::new(),
            next_doc: 1,
            document: None,
            source: None,
            sandbox: String::new(),
            refusal: None,
            trust: sigcheck::TrustList::shipped(),
            verdict_given: false,
            pin_limit: MAX_SAVE_BYTES as u64,
            unexpected: HashSet::new(),
            fill_snapshots: HashMap::new(),
            scrubs: HashMap::new(),
            edit_uploads: HashMap::new(),
            redact_plans: HashMap::new(),
            redact_ids: 0,
            changes: 0,
            #[cfg(debug_assertions)]
            spoil_rollback: false,
            #[cfg(debug_assertions)]
            fill_reuses: 0,
            #[cfg(debug_assertions)]
            skip_burn: false,
        }
    }

    /// Test builds only: sets the largest file that is pinned, so that a test can have a file over
    /// the limit without a file of half a gigabyte.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn set_pin_limit_for_tests(&mut self, limit: u64) {
        self.pin_limit = limit;
    }

    /// Test builds only: the largest file that is pinned now.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn pin_limit_for_tests(&self) -> u64 {
        self.pin_limit
    }

    /// Test builds only: the next fill that is taken back puts back a copy that lost the first
    /// annotation of its first page, as a copy that is not the document would.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn spoil_next_rollback_for_tests(&mut self) {
        self.spoil_rollback = true;
    }

    /// Test builds only: how many fills used the description kept from the fill before them.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn fill_reuses_for_tests(&self) -> u32 {
        self.fill_reuses
    }

    /// Test builds only: the next flatten leaves the boxes it is to burn as they are drawn, as a
    /// flatten that forgot them would.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn skip_next_burn_for_tests(&mut self) {
        self.skip_burn = true;
    }

    /// Test builds only: the check a flatten holds its result to (see `flatten::check_flat`), with
    /// the engine's PDFium.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn check_flat_for_tests(
        &self,
        bytes: &[u8],
        flats: &[scrub::FlatPage],
    ) -> Result<(), ErrorCode> {
        let pdfium = self
            .pdfium
            .as_ref()
            .map_err(|_| ErrorCode::EngineUnavailable)?;
        flatten::check_flat(pdfium, bytes, flats).map_err(|(code, _)| code)
    }

    /// Test builds only: gives the form of a document a search of its actions that found nothing to
    /// block, as a file made to get round the search would. `found_actions` says whether the search
    /// is to have found a reset or a hide somewhere (then a copy is kept before each fill, and a
    /// fill that does more than it should is taken back) or not (then such a fill is kept, and the
    /// document is marked). The form environment is made anew with it.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn blind_form_scan_for_tests(&mut self, doc: u32, found_actions: bool) -> bool {
        let Ok(pdfium) = self.pdfium else {
            return false;
        };
        self.forms.remove(&doc);
        let Some(document) = self.docs.get(&doc) else {
            return false;
        };
        let scan = form_actions::Scan::blind_for_tests(found_actions);
        match forms::FormEnv::create_with_scan(pdfium, document, scan) {
            Ok(env) => {
                self.forms.insert(doc, env);
                true
            }
            Err(_) => false,
        }
    }

    /// Hands the engine the document it may open. This does not read it.
    pub fn set_document(&mut self, file: File) {
        self.document = Some(Box::new(file));
    }

    /// Test builds only: hands over a source that a test can make fail or change.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn set_document_source(&mut self, source: Box<dyn SourceFile>) {
        self.document = Some(source);
    }

    /// Test builds only: replaces the trust list, so that a test can have a signer it trusts.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn set_trust_list_for_tests(&mut self, list: sigcheck::TrustList) {
        self.trust = list;
    }

    /// Records which sandbox layers are in force (for the greeting).
    pub fn set_sandbox(&mut self, layers: &str) {
        self.sandbox = layers.to_string();
    }

    /// Makes every request fail with `message`, and drops the document without reading it. Used
    /// when the sandbox could not be applied.
    pub fn refuse(&mut self, code: ErrorCode, message: &str) {
        self.document = None;
        self.refusal = Some((code, message.to_string()));
    }

    /// True once [`Engine::refuse`] was called: the engine answers the next request and stops.
    pub fn is_refusing(&self) -> bool {
        self.refusal.is_some()
    }

    /// Answers one request.
    pub fn handle(&mut self, request: Request) -> Response {
        self.handle_with_progress(request, &mut |_| {})
    }

    /// As [`Engine::handle`]. A request that takes long (a save, a description of the document)
    /// calls `progress` now and then, so that the caller can tell the app the engine is working.
    pub fn handle_with_progress(
        &mut self,
        request: Request,
        progress: &mut dyn FnMut(u32),
    ) -> Response {
        // Parts of one request report in different units (pages, blocks of the file, bytes
        // written). The app wants one counter that only rises, so make it one here.
        let mut last = 0u32;
        let mut rising = |done: u32| {
            last = done.max(last.saturating_add(1));
            progress(last);
        };
        let reads_a_page = matches!(
            request.body,
            RequestBody::Render { .. }
                | RequestBody::Outline { .. }
                | RequestBody::PageText { .. }
                | RequestBody::PageLinks { .. }
                | RequestBody::Search { .. }
        );
        if changes_the_document(&request.body) {
            self.author_bytes.clear();
        }
        // A plan of a redaction is of the document as it was: any change makes it stale (the
        // apply of a plan takes its own plan out, and counts itself once it is done).
        if changes_a_document(&request.body)
            && !matches!(
                request.body,
                RequestBody::Redact(partridge_protocol::RedactRequest::Apply { .. })
            )
        {
            self.changes = self.changes.wrapping_add(1);
            self.redact_plans.clear();
        }
        if !keeps_fill_snapshots(&request.body) {
            self.fill_snapshots.clear();
        }
        // The first change pins the file. A file that is not what was read, or cannot be read,
        // refuses the change: what PDFium has of it may be a mix of two versions, or have a hole.
        if pins_the_file(&request.body) {
            if let Err((code, message)) = self.pin_source(&mut rising) {
                return Response {
                    id: request.id,
                    body: ResponseBody::Error { code, message },
                };
            }
        }
        let body = match self.dispatch(request.body, &mut rising) {
            Ok(body) => body,
            Err(failure) => {
                let (code, message) = self.refusal_for_failed_read(reads_a_page, failure);
                ResponseBody::Error { code, message }
            }
        };
        Response {
            id: request.id,
            body,
        }
    }

    fn dispatch(
        &mut self,
        body: RequestBody,
        progress: &mut dyn FnMut(u32),
    ) -> Result<ResponseBody, Failure> {
        if let Some(refusal) = &self.refusal {
            return Err(refusal.clone());
        }
        let pdfium = match &self.pdfium {
            Ok(p) => *p,
            Err(message) => return fail(ErrorCode::EngineUnavailable, message.clone()),
        };
        match body {
            RequestBody::Hello { protocol_version } => {
                if protocol_version != PROTOCOL_VERSION {
                    return fail(
                        ErrorCode::ProtocolMismatch,
                        format!(
                            "the app speaks protocol {protocol_version}, the engine {PROTOCOL_VERSION}"
                        ),
                    );
                }
                Ok(ResponseBody::Hello {
                    protocol_version: PROTOCOL_VERSION,
                    engine_version: env!("CARGO_PKG_VERSION").to_string(),
                    pdfium_version: self.pdfium_version.clone(),
                    sandbox: self.sandbox.clone(),
                })
            }
            RequestBody::Open { mut password } => {
                let opened = self.open(pdfium, password.as_deref());
                if let Some(password) = password.as_mut() {
                    wipe(password);
                }
                opened
            }
            RequestBody::Render {
                doc,
                page,
                width,
                height,
            } => self.render(doc, page, width, height),
            RequestBody::Close { doc } => {
                // Closing an unknown id is not an error: the end state is the same.
                self.forms.remove(&doc);
                self.docs.remove(&doc);
                self.saves.remove(&doc);
                self.tools.remove(&doc);
                self.passwords.remove(&doc);
                self.annots.remove(&doc);
                self.author_bytes.remove(&doc);
                self.unexpected.remove(&doc);
                self.fill_snapshots.remove(&doc);
                self.scrubs.remove(&doc);
                self.edit_uploads.remove(&doc);
                self.redact_plans.remove(&doc);
                Ok(ResponseBody::Closed)
            }
            RequestBody::Pages(request) => pages::handle(self, pdfium, request, progress),
            RequestBody::Sign(request) => {
                // A document that holds a change nobody asked for (see `fill_field`) is not signed:
                // the signature would vouch for it.
                if let partridge_protocol::SignRequest::Begin(spec) = &request {
                    if self.unexpected.contains(&spec.doc) {
                        return fail(
                            ErrorCode::SignRefused,
                            "a change of this document did more than it was asked to and could not be taken back, so it is not signed; save a copy and check it first",
                        );
                    }
                }
                signing::handle(self, pdfium, request, progress)
            }
            RequestBody::PinState { doc } => {
                self.document(doc)?;
                Ok(ResponseBody::PinState {
                    pinned: self.pinned(),
                })
            }
            RequestBody::Author(request) => author::glue::handle(self, pdfium, request, progress),
            RequestBody::Edit(request) => edit::handle(self, pdfium, request, progress),
            RequestBody::Redact(partridge_protocol::RedactRequest::Check { doc, spec }) => {
                self.document(doc)?;
                // The file must be what was read, and it is read whole (pinned) for the check: what
                // is checked is the bytes of the file, not the document with its changes.
                self.check_source(progress)?;
                self.pin_source(progress)?;
                let Some(source) = self.source.clone() else {
                    return fail(ErrorCode::Internal, "the document has no file behind it");
                };
                let verdict = {
                    let guard = source::lock(&source);
                    match guard.pinned_bytes() {
                        Some(bytes) => selfcheck::check(pdfium, bytes, &spec, progress),
                        // A file the engine does not hold in memory (over the limit, or no memory
                        // for it) is not checked.
                        None => partridge_protocol::Verdict::CouldNotCheck(
                            partridge_protocol::Unchecked::TooLarge,
                        ),
                    }
                };
                drop(spec);
                self.check_source(progress)?;
                Ok(ResponseBody::Redact(
                    partridge_protocol::RedactResponse::Checked(verdict),
                ))
            }
            RequestBody::Redact(partridge_protocol::RedactRequest::Survey { doc }) => {
                let bytes = self.scrub_input(pdfium, doc, progress)?;
                let report = scrub::survey(&bytes).map_err(scrub::ScrubError::into_failure)?;
                Ok(ResponseBody::Redact(
                    partridge_protocol::RedactResponse::Surveyed(report),
                ))
            }
            RequestBody::Redact(partridge_protocol::RedactRequest::Scrub { doc, set }) => {
                pages::content_writable(self.document(doc)?, ErrorCode::ScrubUnreadable)?;
                self.scrub(pdfium, doc, set, progress)
            }
            RequestBody::Redact(partridge_protocol::RedactRequest::Flatten { doc, spec }) => {
                flatten::run(self, pdfium, doc, spec, progress)
            }
            RequestBody::Redact(partridge_protocol::RedactRequest::Plan { doc, spec }) => {
                redact::plan(self, pdfium, doc, spec, progress)
            }
            RequestBody::Redact(partridge_protocol::RedactRequest::Apply { doc, plan }) => {
                redact::apply(self, pdfium, doc, plan, progress)
            }
            RequestBody::Outline { doc } => {
                let document = self.document(doc)?;
                let items = text::outline(document);
                self.refuse_if_changed()?;
                Ok(ResponseBody::Outline { items })
            }
            RequestBody::PageText { doc, page } => self.with_page(doc, page, |p| {
                let chars = text::page_chars(p, true).map_err(|_| {
                    (
                        ErrorCode::Corrupt,
                        "the text of the page could not be read".to_string(),
                    )
                })?;
                Ok(ResponseBody::PageText {
                    text: chars.iter().map(|c| c.ch).collect(),
                    rects: chars.iter().map(|c| c.rect).collect(),
                })
            }),
            RequestBody::PageLinks { doc, page } => {
                let count = self.document(doc)?.pages().len() as usize;
                self.with_page(doc, page, |p| {
                    Ok(ResponseBody::PageLinks {
                        links: text::page_links(p, count),
                    })
                })
            }
            RequestBody::FontReport => Ok(ResponseBody::FontReport {
                missed: fonts::scripts_of_bits(self.missed_fonts.load(Ordering::Relaxed)),
            }),
            RequestBody::Search { doc, page, query } => self.with_page(doc, page, |p| {
                let chars = text::page_chars(p, false).map_err(|_| {
                    (
                        ErrorCode::Corrupt,
                        "the text of the page could not be read".to_string(),
                    )
                })?;
                let plain: Vec<char> = chars.iter().map(|c| c.ch).collect();
                Ok(ResponseBody::Matches {
                    matches: text::find_matches(&plain, &query),
                })
            }),
            RequestBody::DocInfo { doc } => {
                let document = self.document(doc)?;
                // Before anything else: a file that changed under the document is the first thing
                // the user has to hear, not a question about replacing it.
                self.check_source(progress)?;
                let marks = save::Marks {
                    pinned: self.pinned(),
                    unexpected: self.unexpected.contains(&doc),
                };
                Ok(save::doc_info(
                    document,
                    self.source.as_deref(),
                    marks,
                    progress,
                ))
            }
            RequestBody::Fingerprint { doc } => {
                let document = self.document(doc)?;
                self.check_source(progress)?;
                let print = save::fingerprint(document, progress)?;
                self.check_source(progress)?;
                Ok(print)
            }
            RequestBody::Signatures { doc, now } => {
                let document = self.document(doc)?;
                // One time limit for all of it: the look at the file before, the check of each
                // signature, and the look at the file after, which is what makes the report
                // about this file and no other. The signatures stop a little before the end, so
                // that the last look has time left and a signature that was finished is not lost
                // because a slow one came after it.
                let total = signatures::check_time();
                let deadline = Instant::now() + total;
                let work_deadline = deadline - signatures::last_look_reserve(total);
                self.check_source_until(Some(deadline), progress)?;
                let Some(source) = self.source.clone() else {
                    return fail(ErrorCode::Internal, "the document has no file behind it");
                };
                let mut report = signatures::report(
                    pdfium,
                    document,
                    &source,
                    &self.trust,
                    now,
                    work_deadline,
                    progress,
                )?;
                let last_look = source::lock(&source).verify_until(Some(deadline), progress);
                match last_look {
                    Ok(()) => {}
                    // The file may have changed while the signatures were checked, and there was
                    // no time left to see. What was found as wrong stays; what was found to hold
                    // is not shown as holding.
                    Err(source::Problem::TimedOut) => signatures::leave_unconfirmed(&mut report),
                    Err(problem) => return Err(save::source_failure(problem)),
                }
                if report.total > 0 || report.unlisted > 0 || !report.items.is_empty() {
                    self.verdict_given = true;
                }
                Ok(ResponseBody::Signatures { report })
            }
            RequestBody::SaveBegin { doc } => {
                // A buffer from an earlier save is gone before the next one is made.
                self.saves.remove(&doc);
                let document = self.document(doc)?;
                // The file must be what it was when the parts that are in memory were read: the
                // parts that are not are read now, and a mix of two versions is not a document.
                self.check_source(progress)?;
                // Written twice, so that what nothing refers to is not in the file (see there).
                let password = self.passwords.get(&doc).map(|s| s.0.as_str());
                let mut bytes = save::serialise_clean(pdfium, document, password, progress)?;
                self.check_source(progress)?;
                // A scrubbed document is written by the scrub's writer, with what it took out taken
                // out again: one full rewrite in the shape the self-check reads.
                // Its file identifier is made anew, at random, so that it ties the file to no other.
                if let Some(set) = self.scrubs.get(&doc) {
                    bytes = scrub::apply(&bytes, set)
                        .map_err(scrub::ScrubError::into_save_failure)
                        .and_then(scrub::with_fresh_id)?;
                }
                let size = bytes.len() as u32;
                self.saves.insert(doc, bytes);
                Ok(ResponseBody::SaveReady { size })
            }
            RequestBody::SaveChunk { doc, offset, len } => {
                self.document(doc)?;
                if len as usize > MAX_SAVE_CHUNK {
                    return fail(ErrorCode::InvalidRequest, "the piece is too long");
                }
                let Some(bytes) = self.saves.get(&doc) else {
                    return fail(ErrorCode::InvalidRequest, "no save is under way");
                };
                let start = offset as usize;
                let end = start
                    .checked_add(len as usize)
                    .filter(|e| *e <= bytes.len());
                let Some(end) = end else {
                    return fail(ErrorCode::InvalidRequest, "the piece is past the end");
                };
                Ok(ResponseBody::SaveData {
                    offset,
                    data: bytes[start..end].to_vec(),
                })
            }
            RequestBody::FormInfo { doc } => {
                let document = self.document(doc)?;
                let info = forms::info(pdfium, document, self.source.as_deref(), progress)?;
                // The environment is made here and not at the first listing, because making it
                // writes the whole document out to look for actions, and this is a request that
                // may take long and report its progress. Listing and setting use it afterwards.
                // If it cannot be made, the first listing says why.
                if matches!(
                    info,
                    ResponseBody::FormInfo {
                        kind: FormKind::Acro,
                        ..
                    }
                ) && !self.forms.contains_key(&doc)
                {
                    let document = self.document(doc)?;
                    if let Ok(env) =
                        forms::FormEnv::create(pdfium, document, self.source.as_deref(), progress)
                    {
                        self.forms.insert(doc, env);
                    }
                }
                Ok(info)
            }
            RequestBody::ListFormFields { doc, page } => self.with_form(pdfium, doc, |env| {
                Ok(ResponseBody::FormFields {
                    fields: env.list(page)?,
                })
            }),
            RequestBody::SetFormField {
                doc,
                page,
                index,
                name,
                value,
            } => self.fill_field(pdfium, doc, page, index, &name, &value, progress),
            RequestBody::SaveEnd { doc } => {
                self.saves.remove(&doc);
                Ok(ResponseBody::SaveEnded)
            }
            RequestBody::ListAnnots { doc, page } => {
                let (document, state) = self.annotating(doc)?;
                Ok(ResponseBody::Annots {
                    items: state.list(document, page)?,
                })
            }
            RequestBody::AddMarkup {
                doc,
                page,
                kind,
                color,
                start,
                end,
            } => {
                let (document, state) = self.annotating(doc)?;
                let item = state.add_markup(document, page, kind, color, start, end)?;
                Ok(ResponseBody::Annot { item })
            }
            RequestBody::AddNote {
                doc,
                page,
                x,
                y,
                color,
                text,
            } => {
                let (document, state) = self.annotating(doc)?;
                let item = state.add_note(document, page, x, y, color, &text)?;
                Ok(ResponseBody::Annot { item })
            }
            RequestBody::AddInk {
                doc,
                page,
                color,
                width,
                strokes,
            } => {
                let (document, state) = self.annotating(doc)?;
                let item = state.add_ink(document, page, color, width, strokes)?;
                Ok(ResponseBody::Annot { item })
            }
            RequestBody::AddStamp {
                doc,
                page,
                x,
                y,
                stamp,
            } => {
                let (document, state) = self.annotating(doc)?;
                let item = state.add_stamp(document, page, x, y, stamp)?;
                Ok(ResponseBody::Annot { item })
            }
            RequestBody::AddSignature {
                doc,
                page,
                rect,
                color,
                mark,
            } => {
                let (document, state) = self.annotating(doc)?;
                let item = state.add_signature(document, page, rect, color, mark)?;
                Ok(ResponseBody::Annot { item })
            }
            RequestBody::PlaceSignature {
                doc,
                page,
                id,
                rect,
            } => {
                let (document, state) = self.annotating(doc)?;
                let item = state.place_signature(document, page, id, rect)?;
                Ok(ResponseBody::Annot { item })
            }
            RequestBody::UpdateAnnot {
                doc,
                page,
                id,
                text,
                color,
                dx,
                dy,
            } => {
                let (document, state) = self.annotating(doc)?;
                let item = state.update(document, page, id, text.as_deref(), color, dx, dy)?;
                Ok(ResponseBody::Annot { item })
            }
            RequestBody::RemoveAnnot { doc, page, id } => {
                let (document, state) = self.annotating(doc)?;
                state.remove(document, page, id)?;
                Ok(ResponseBody::AnnotRemoved)
            }
            RequestBody::RestoreAnnot { doc, page, id } => {
                let (document, state) = self.annotating(doc)?;
                let item = state.restore(document, page, id)?;
                Ok(ResponseBody::Annot { item })
            }
        }
    }

    /// The document as a save writes it, for the scrub to read: refused for an encrypted document
    /// (V7), and only when the file behind it is still what was read.
    fn scrub_input(
        &self,
        pdfium: &'static Pdfium,
        doc: u32,
        progress: &mut dyn FnMut(u32),
    ) -> Result<Vec<u8>, Failure> {
        let document = self.document(doc)?;
        if save::security_revision(document) != 0 {
            return Err(scrub::ScrubError::Encrypted.into_failure());
        }
        self.check_source(progress)?;
        let password = self.passwords.get(&doc).map(|s| s.0.as_str());
        let bytes = save::serialise_clean(pdfium, document, password, progress)?;
        self.check_source(progress)?;
        Ok(bytes)
    }

    /// Takes the places of `set` out of the document: the document is written out, scrubbed in one
    /// full rewrite, and loaded in its place. The copies kept for a step back are let go of (a step
    /// back would bring what was taken out back), and every later save is scrubbed again.
    fn scrub(
        &mut self,
        pdfium: &'static Pdfium,
        doc: u32,
        set: partridge_protocol::ScrubSet,
        progress: &mut dyn FnMut(u32),
    ) -> Result<ResponseBody, Failure> {
        let bytes = self.scrub_input(pdfium, doc, progress)?;
        let set = set.union(self.scrubs.get(&doc).copied().unwrap_or_default());
        let (out, report) =
            scrub::apply_report(&bytes, set).map_err(scrub::ScrubError::into_failure)?;
        drop(bytes);
        pages::replace_document(self, pdfium, doc, None, out)?;
        self.tools.entry(doc).or_default().forget_snapshots();
        self.annots.remove(&doc);
        self.author_bytes.remove(&doc);
        self.fill_snapshots.remove(&doc);
        self.scrubs
            .insert(doc, set.union(partridge_protocol::ScrubSet::REQUIRED));
        Ok(ResponseBody::Redact(
            partridge_protocol::RedactResponse::Scrubbed(report),
        ))
    }

    /// Test builds only: lets a test change an open document the way a later editing feature
    /// will, so that a save has something to write.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn edit_for_tests<T>(
        &mut self,
        doc: u32,
        edit: impl FnOnce(&mut PdfDocument<'static>) -> T,
    ) -> Option<T> {
        self.docs.get_mut(&doc).map(edit)
    }

    /// Test builds only: sets what the page tools keep for a document (smaller limits than the
    /// real ones, to see what happens when they are reached).
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn set_page_tools_for_tests(&mut self, doc: u32, tools: pages::PageTools) {
        self.tools.insert(doc, tools);
    }

    /// Test builds only: `None` while the form environment of a document has not been made, and
    /// otherwise how many times it searched the pages for the other widgets of a field.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn form_scans_for_tests(&self, doc: u32) -> Option<u32> {
        self.forms.get(&doc).map(forms::FormEnv::scans_for_tests)
    }

    /// Runs `f` on the form environment of a document, making the environment first if it is not
    /// there yet.
    fn with_form<T>(
        &mut self,
        pdfium: &'static Pdfium,
        doc: u32,
        f: impl FnOnce(&forms::FormEnv) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        if !self.forms.contains_key(&doc) {
            let document = self.document(doc)?;
            let env =
                forms::FormEnv::create(pdfium, document, self.source.as_deref(), &mut |_| {})?;
            self.forms.insert(doc, env);
        }
        let env = self
            .forms
            .get(&doc)
            .ok_or((ErrorCode::UnknownDocument, "no such document".to_string()))?;
        f(env)
    }

    /// The document and what the engine keeps of its annotations. A save looks at the file the
    /// document is read from (see `check_source`), so a change made while the file was altered
    /// by someone else is not written.
    fn annotating(
        &mut self,
        doc: u32,
    ) -> Result<(&mut PdfDocument<'static>, &mut annots::DocAnnots), Failure> {
        let document = self
            .docs
            .get_mut(&doc)
            .ok_or((ErrorCode::UnknownDocument, "no such document".to_string()))?;
        Ok((document, self.annots.entry(doc).or_default()))
    }

    /// Pins the file the document is read from (see the `source` module). A file over the limit is
    /// left as it is: it is watched as before, and the change goes on.
    fn pin_source(&mut self, progress: &mut dyn FnMut(u32)) -> Result<(), Failure> {
        let Some(source) = &self.source else {
            return Ok(());
        };
        match source::lock(source).pin(self.pin_limit, progress) {
            Ok(()) | Err(PinRefusal::TooBig) => Ok(()),
            Err(PinRefusal::Problem(problem)) => Err(save::source_failure(problem)),
        }
    }

    /// True when the file the document is read from is held in memory.
    fn pinned(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| source::lock(source).pinned())
    }

    /// Fills in a field and checks that nothing but that field changed (see `changecheck`). When
    /// the search of the form's actions found a reset or a hide anywhere, the document is copied
    /// in memory first, and a fill that changed anything else is taken back from the copy
    /// (`EditUnexpected`). Without such an action a fill that changes anything else cannot
    /// happen; if it does all the same, it is kept, the document is marked, and it takes no more
    /// fills and is not written over its file (`EditUnexpectedKept`). A form that cannot be
    /// described before the fill is not filled in.
    #[allow(clippy::too_many_arguments)]
    fn fill_field(
        &mut self,
        pdfium: &'static Pdfium,
        doc: u32,
        page: u32,
        index: u32,
        name: &str,
        value: &partridge_protocol::FormValue,
        progress: &mut dyn FnMut(u32),
    ) -> Result<ResponseBody, Failure> {
        if self.unexpected.contains(&doc) {
            return fail(
                ErrorCode::FormFieldRefused,
                "an earlier change of this form changed other fields as well, so no more fields are filled in; save a copy to keep the work",
            );
        }
        match self.fill_once(pdfium, doc, page, index, name, value, true, progress)? {
            Filled::Done(answer) => Ok(answer),
            // The description kept from the last fill was not the document any more: the fill was
            // taken back, and is made once more with a description taken now.
            Filled::Stale => {
                match self.fill_once(pdfium, doc, page, index, name, value, false, progress)? {
                    Filled::Done(answer) => Ok(answer),
                    Filled::Stale => fail(
                        ErrorCode::Internal,
                        "the form could not be described twice the same way",
                    ),
                }
            }
        }
    }

    /// One fill (see `fill_field`). With `reuse`, the description of the document after the last
    /// fill stands for the one before this fill, when nothing but reads happened since and a copy
    /// to take the fill back from is made: a deviation is then first checked against a description
    /// of the copy, and when the two differ the kept description was stale ([`Filled::Stale`]).
    #[allow(clippy::too_many_arguments)]
    fn fill_once(
        &mut self,
        pdfium: &'static Pdfium,
        doc: u32,
        page: u32,
        index: u32,
        name: &str,
        value: &partridge_protocol::FormValue,
        reuse: bool,
        progress: &mut dyn FnMut(u32),
    ) -> Result<Filled, Failure> {
        // Made first, so that the description before the fill is of the form as it is filled.
        self.with_form(pdfium, doc, |_| Ok(()))?;
        let kept = self.fill_snapshots.remove(&doc);
        let env = self
            .forms
            .get(&doc)
            .ok_or((ErrorCode::UnknownDocument, "no such document".to_string()))?;
        let scope = changecheck::Scope::annotations(changecheck::Pages::All);
        let copy = if env.holds_state_actions() {
            let document = self.document(doc)?;
            let bytes =
                save::serialise_up_to(document, MAX_SAVE_BYTES, progress).map_err(|_| {
                    (
                    ErrorCode::FormFieldRefused,
                    "the form could not be copied before the change, so the field was not filled in"
                        .to_string(),
                )
                })?;
            Some((bytes, env.scan_to_keep()))
        } else {
            None
        };
        // A kept description is used only with a copy: a description that turns out stale can then
        // be told from a fill that did too much (see `put_form_back`).
        let (before, reused) = match kept.filter(|_| reuse && copy.is_some()) {
            Some(kept) => (kept, true),
            None => (
                env.snapshot(&scope, progress).map_err(|why| {
                    (
                        ErrorCode::FormFieldRefused,
                        format!("the form could not be read to check the change ({why}), so the field was not filled in"),
                    )
                })?,
                false,
            ),
        };
        #[cfg(debug_assertions)]
        if reused {
            self.fill_reuses += 1;
        }
        // The field the fill reached, by its full name (`None` when it was refused before the
        // focus came to any widget, so nothing could have run).
        let mut reached = None;
        let filled = env.set(page, index, name, value, &mut reached);
        let after = env.snapshot(&scope, progress);
        let expect = match &reached {
            Some(full) => changecheck::Expect::OnlyField(full.clone()),
            None => changecheck::Expect::Nothing,
        };
        let verdict = match &after {
            Ok(after) => changecheck::check(&before, after, &expect).map_err(|d| d.to_string()),
            Err(why) => Err(format!(
                "the form could not be read after the change ({why})"
            )),
        };
        match verdict {
            Ok(()) => {
                let answer = filled.and_then(|()| {
                    Ok(ResponseBody::FormFields {
                        fields: env.list(page)?,
                    })
                });
                if let (Ok(after), Ok(_)) = (after, &answer) {
                    self.fill_snapshots.insert(doc, after);
                }
                answer.map(Filled::Done)
            }
            Err(what) => match copy {
                Some((bytes, scan)) => {
                    self.put_form_back(pdfium, doc, bytes, scan, &before, reused, &what, progress)
                }
                None => Ok(Filled::Done(self.keep_unexpected(
                    doc,
                    format!("filling in the field changed more than the field: {what}"),
                )?)),
            },
        }
    }

    /// Marks a document that holds a change it was not asked for, and gives the failure that says
    /// so (see `fill_field`).
    fn keep_unexpected(&mut self, doc: u32, words: String) -> Result<ResponseBody, Failure> {
        self.unexpected.insert(doc);
        self.fill_snapshots.remove(&doc);
        fail(ErrorCode::EditUnexpectedKept, words)
    }

    /// Takes a fill back from the copy made before it, and checks that the document is what it was
    /// before the fill: the copy is described and compared with `before`. Only a document that
    /// shows nothing else is answered as taken back. When the copy cannot be put in place, its form
    /// cannot be made again, or it shows something else, the document is marked and the answer is
    /// `EditUnexpectedKept` (the copy, when it loaded, stays: it is the better of the two). When
    /// `before` was a description kept from the last fill (`reused`) and the copy differs from it,
    /// the description was stale, not the fill: the answer is [`Filled::Stale`].
    #[allow(clippy::too_many_arguments)]
    fn put_form_back(
        &mut self,
        pdfium: &'static Pdfium,
        doc: u32,
        bytes: Vec<u8>,
        scan: form_actions::Scan,
        before: &changecheck::Snapshot,
        reused: bool,
        what: &str,
        progress: &mut dyn FnMut(u32),
    ) -> Result<Filled, Failure> {
        self.fill_snapshots.remove(&doc);
        let pages = self.document(doc)?.pages().len();
        let password = self.passwords.get(&doc).map(|s| s.0.clone());
        let loaded = pdfium
            .load_pdf_from_byte_vec(bytes, password.as_deref())
            .ok()
            .filter(|copy| copy.pages().len() == pages);
        let not_back = |why: &str| {
            format!(
                "filling in the field changed more than the field ({what}), and the change could not be taken back ({why})"
            )
        };
        let Some(loaded) = loaded else {
            return Ok(Filled::Done(
                self.keep_unexpected(doc, not_back("the copy did not load"))?,
            ));
        };
        // The environment belongs to the document it was made for: it goes first.
        self.forms.remove(&doc);
        self.docs.insert(doc, loaded);
        #[cfg(debug_assertions)]
        if self.spoil_rollback {
            self.spoil_rollback = false;
            self.edit_for_tests(doc, |document| {
                if let Ok(mut page) = document.pages().get(0) {
                    if let Ok(first) = page.annotations_mut().get(0) {
                        let _ = page.annotations_mut().delete_annotation(first);
                    }
                }
            });
        }
        let env = match self.docs.get(&doc) {
            Some(document) => forms::FormEnv::create_with_scan(pdfium, document, scan).ok(),
            None => None,
        };
        let Some(env) = env else {
            return Ok(Filled::Done(self.keep_unexpected(
                doc,
                not_back("the form of the copy could not be opened"),
            )?));
        };
        let scope = changecheck::Scope::annotations(changecheck::Pages::All);
        let restored = env.snapshot(&scope, progress);
        self.forms.insert(doc, env);
        let exact = match &restored {
            Ok(restored) => changecheck::check(before, restored, &changecheck::Expect::Nothing),
            Err(_) => Err(changecheck::Deviation {
                page: None,
                kind: changecheck::DeviationKind::PagesCompared,
            }),
        };
        match exact {
            Ok(()) => fail(
                ErrorCode::EditUnexpected,
                format!(
                    "filling in the field changed more than the field ({what}), so the change was taken back"
                ),
            ),
            // The kept description differs from the copy only in appearances: a read since the last
            // fill drew a widget anew (PDFium writes a missing or outdated appearance when it loads
            // a page). The values, flags, boxes and texts of the copy are those of the document
            // before the fill, so the fill is made again with a description taken now.
            Err(_)
                if reused
                    && restored
                        .as_ref()
                        .is_ok_and(|r| changecheck::differ_only_in_looks(before, r)) =>
            {
                Ok(Filled::Stale)
            }
            Err(differs) => Ok(Filled::Done(self.keep_unexpected(
                doc,
                not_back(&format!("the copy is not the form as it was: {differs}")),
            )?)),
        }
    }

    /// Fails when the file the document is read from changed, or a read of it failed.
    fn check_source(&self, progress: &mut dyn FnMut(u32)) -> Result<(), Failure> {
        self.check_source_until(None, progress)
    }

    /// As [`Engine::check_source`], and fails when `deadline` passes before it is done.
    fn check_source_until(
        &self,
        deadline: Option<Instant>,
        progress: &mut dyn FnMut(u32),
    ) -> Result<(), Failure> {
        match &self.source {
            Some(source) => source::lock(source)
                .verify_until(deadline, progress)
                .map_err(save::source_failure),
            None => Ok(()),
        }
    }

    /// After a report on the signatures was handed out, a verdict stands for the bytes it was made
    /// from and for no others. A read of the file that finds other bytes (the guard hands them to
    /// PDFium all the same) must not be shown as part of the same document: the answer is
    /// `SourceChanged`, and the window drops the verdict. Before any report there is no verdict to
    /// protect, and a document is drawn as it always was.
    ///
    /// The same goes for a read that failed: PDFium leaves out the part it could not read and goes
    /// on, so a page can lose content that was signed (a stamp, say) and still be drawn. That is
    /// `SourceUnreadable`, and it stays, because what PDFium parsed may keep the hole.
    fn refuse_if_changed(&self) -> Result<(), Failure> {
        if !self.verdict_given {
            return Ok(());
        }
        match self
            .source
            .as_ref()
            .and_then(|source| source::lock(source).known_problem())
        {
            Some(problem) => Err(save::source_failure(problem)),
            None => Ok(()),
        }
    }

    /// The answer to a read of a page that failed. When the file is not what it was (or a read of
    /// it failed), the failure may be that, and the window has to hear it, so that it drops the
    /// verdict, and not a plain "could not be drawn" that leaves the badge up.
    fn refusal_for_failed_read(&self, reads_a_page: bool, failure: Failure) -> Failure {
        if reads_a_page && matches!(failure.0, ErrorCode::Corrupt | ErrorCode::RenderFailed) {
            if let Err(refusal) = self.refuse_if_changed() {
                return refusal;
            }
        }
        failure
    }

    fn document(&self, doc: u32) -> Result<&PdfDocument<'static>, Failure> {
        self.docs
            .get(&doc)
            .ok_or((ErrorCode::UnknownDocument, "no such document".to_string()))
    }

    /// Loads one page of an open document and runs `f` on it.
    fn with_page<T>(
        &self,
        doc: u32,
        page: u32,
        f: impl FnOnce(&PdfPage) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let document = self.document(doc)?;
        let pages = document.pages();
        if page as i64 >= pages.len() as i64 {
            return fail(ErrorCode::PageOutOfRange, "the page does not exist");
        }
        let page = pages
            .get(page as PdfPageIndex)
            .map_err(|_| (ErrorCode::Corrupt, "the page could not be read".to_string()))?;
        let out = f(&page)?;
        self.refuse_if_changed()?;
        Ok(out)
    }

    fn open(
        &mut self,
        pdfium: &'static Pdfium,
        password: Option<&str>,
    ) -> Result<ResponseBody, Failure> {
        // The engine does not open files. It reads the one the app handed over, once.
        let Some(mut file) = self.document.take() else {
            return fail(
                ErrorCode::InvalidRequest,
                "no document was handed to the engine, or it was opened already",
            );
        };
        if !file.is_plain_file() {
            return fail(ErrorCode::Io, "the handle is not a file");
        }
        let Ok(guard) = SourceGuard::new(file) else {
            return fail(ErrorCode::Io, "the file could not be looked at");
        };
        let guard = Arc::new(Mutex::new(guard));
        // The file is read on demand by PDFium (through a custom reader that seeks and reads the
        // inherited handle); it is not loaded into memory as a whole. The reader watches the
        // file, so that a save can tell whether it changed.
        let doc = pdfium
            .load_pdf_from_reader(GuardedReader::new(guard.clone()), password)
            .map_err(|e| map_open_error(e, password.is_some()))?;
        // A file can claim any number of pages in a few bytes. The window lays out every page that
        // is reported, so the number is held to what a real document has.
        if doc.pages().len() as usize > partridge_protocol::MAX_PAGES {
            return fail(
                ErrorCode::TooManyPages,
                format!(
                    "the document has more than {} pages, which is more than Patient Partridge opens",
                    partridge_protocol::MAX_PAGES
                ),
            );
        }
        self.source = Some(guard);
        // A report about an earlier file says nothing about this one.
        self.verdict_given = false;
        // One unreadable page must not refuse the whole document: it gets a placeholder size. A
        // run of them is a tree that does not hold the pages it claims, and that is refused:
        // every lookup of a page that cannot be found walks the tree again inside PDFium.
        let pages = match pages::page_sizes_checked(&doc) {
            Ok(pages) => pages,
            Err(failure) => {
                // Nothing is kept of this file.
                self.source = None;
                return Err(failure);
            }
        };
        let id = self.next_doc;
        self.next_doc = self.next_doc.wrapping_add(1).max(1);
        if let Some(password) = password {
            self.passwords
                .insert(id, pages::Secret(password.to_string()));
        }
        self.docs.insert(id, doc);
        Ok(ResponseBody::Opened { doc: id, pages })
    }

    fn render(
        &mut self,
        doc: u32,
        page: u32,
        width: u32,
        height: u32,
    ) -> Result<ResponseBody, Failure> {
        check_render_size(width, height).map_err(|m| (ErrorCode::InvalidRequest, m))?;
        let document = self
            .docs
            .get(&doc)
            .ok_or((ErrorCode::UnknownDocument, "no such document".to_string()))?;
        let pages = document.pages();
        if page as i64 >= pages.len() as i64 {
            return fail(ErrorCode::PageOutOfRange, "the page does not exist");
        }
        let page = pages
            .get(page as PdfPageIndex)
            .map_err(|_| (ErrorCode::Corrupt, "the page could not be read".to_string()))?;
        let config = PdfRenderConfig::new().set_target_size(width as Pixels, height as Pixels);
        let bitmap = page.render_with_config(&config).map_err(|_| {
            (
                ErrorCode::RenderFailed,
                "the page could not be drawn".to_string(),
            )
        })?;
        if bitmap.width() as u32 != width || bitmap.height() as u32 != height {
            return fail(
                ErrorCode::RenderFailed,
                "the page was drawn at a wrong size",
            );
        }
        self.refuse_if_changed()?;
        Ok(ResponseBody::Rendered {
            width,
            height,
            rgba: bitmap.as_rgba_bytes(),
        })
    }
}

/// The loaded library, and the scripts the font source had to refuse (a bit for each).
type Loaded = (&'static Pdfium, Arc<AtomicU8>);

/// The folder as a full path. On Windows this does not ask the mount manager for the DOS name of
/// the volume (what `canonicalize` does), because the engine runs in an AppContainer that may not
/// open that device. The app names the folder, so there is nothing to resolve; it only has to be one.
#[cfg(windows)]
fn resolve_folder(dir: &Path) -> std::io::Result<PathBuf> {
    let full = std::path::absolute(dir)?;
    // `metadata` says why when the folder cannot be reached (access denied, for one), where
    // `is_dir` would only say no.
    if std::fs::metadata(&full)?.is_dir() {
        Ok(full)
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "it is not a folder",
        ))
    }
}

#[cfg(not(windows))]
fn resolve_folder(dir: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(dir)
}

fn load_pdfium(
    dir: &Path,
    fonts_dir: &Path,
    system_fonts: Vec<(FontScript, File)>,
) -> Result<Loaded, String> {
    let dir = resolve_folder(dir)
        .map_err(|e| format!("the PDFium folder {} is not usable: {e}", dir.display()))?;
    let library = Pdfium::pdfium_platform_library_name_at_path(&dir);
    let bindings = Pdfium::bind_to_library(&library).map_err(|e| {
        format!(
            "the PDFium library {} could not be loaded: {e}",
            library.display()
        )
    })?;
    let pdfium = Pdfium::new(bindings);
    // PDFium must not look for fonts on the system: it cannot open files once the sandbox is on.
    // It gets the fonts of the `fonts` folder and the system fonts the app handed over from
    // memory, and its built-in ones for the rest.
    let mut provider = fonts::MemoryFonts::load_dir(fonts_dir);
    for (script, file) in system_fonts {
        provider.add_system(script, file);
    }
    let missed = provider.missed_scripts();
    // The font source lives as long as the process, like the library.
    let source = sysfontinfo::SysFontInfo::new(provider).into_ptr();
    // SAFETY: the pointer is to a structure that is never freed, built for this interface.
    unsafe { pdfium.bindings().FPDF_SetSystemFontInfo(source) };
    // The engine lives as long as the process: leaking gives every document a 'static library.
    Ok((Box::leak(Box::new(pdfium)), missed))
}

/// A small document in the engine itself. Drawing it before the sandbox is applied makes PDFium
/// set up everything it sets up lazily (font tables, decoders, caches), so that this does not
/// happen later, when the engine can no longer ask the system for anything.
const WARM_UP_PDF: &[u8] = include_bytes!("warm-up.pdf");

fn warm_up(pdfium: &'static Pdfium) {
    let Ok(doc) = pdfium.load_pdf_from_byte_slice(WARM_UP_PDF, None) else {
        return;
    };
    let pages = doc.pages();
    for index in 0..pages.len() {
        let Ok(page) = pages.get(index) else { continue };
        let config = PdfRenderConfig::new().set_target_size(240, 320);
        let _ = page.render_with_config(&config).map(|b| b.as_rgba_bytes());
        let _ = text::page_chars(&page, true);
        let _ = text::page_links(&page, pages.len() as usize);
    }
    let _ = text::outline(&doc);
    pages::warm_up(pdfium, &doc);
}

fn map_open_error(error: PdfiumError, password_given: bool) -> Failure {
    match error {
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError) => {
            if password_given {
                (
                    ErrorCode::PasswordIncorrect,
                    "the password is not correct".to_string(),
                )
            } else {
                (
                    ErrorCode::PasswordRequired,
                    "the file is protected by a password".to_string(),
                )
            }
        }
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::FormatError) => (
            ErrorCode::Corrupt,
            "the file is not a valid PDF or is damaged".to_string(),
        ),
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::SecurityError) => (
            ErrorCode::Unsupported,
            "the file uses a security setting that is not supported".to_string(),
        ),
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::FileError)
        | PdfiumError::IoError(_) => (ErrorCode::Io, "the file could not be read".to_string()),
        _ => (
            ErrorCode::Corrupt,
            "the file could not be opened as a PDF".to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn args_are_parsed() {
        assert_eq!(parse_args(os(&[])).unwrap(), Args::default());
        assert_eq!(
            parse_args(os(&["--pdfium-dir", "/opt/pdfium"]))
                .unwrap()
                .pdfium_dir,
            Some(PathBuf::from("/opt/pdfium"))
        );
        assert!(parse_args(os(&["--pdfium-dir"])).is_err());
        assert!(parse_args(os(&["--open", "x.pdf"])).is_err());
        let args = parse_args(os(&["--font", "japanese=4", "--font", "thai=5"])).unwrap();
        assert_eq!(
            args.fonts,
            vec![(FontScript::Japanese, 4), (FontScript::Thai, 5)]
        );
        assert!(parse_args(os(&["--font", "latin=4"])).is_err());
        assert!(parse_args(os(&["--font", "japanese"])).is_err());
    }

    #[test]
    fn every_request_that_changes_a_document_pins_the_file() {
        use partridge_protocol::{
            AnnotKind, AuthorRequest, FormValue, PagesRequest, SignatureMark, StampKind,
        };
        let doc = 1;
        let changes = [
            RequestBody::SetFormField {
                doc,
                page: 0,
                index: 0,
                name: "a".into(),
                value: FormValue::Text("b".into()),
            },
            RequestBody::AddMarkup {
                doc,
                page: 0,
                kind: AnnotKind::Highlight,
                color: [0; 4],
                start: 0,
                end: 1,
            },
            RequestBody::AddNote {
                doc,
                page: 0,
                x: 0.0,
                y: 0.0,
                color: [0; 4],
                text: String::new(),
            },
            RequestBody::AddInk {
                doc,
                page: 0,
                color: [0; 4],
                width: 1.0,
                strokes: Vec::new(),
            },
            RequestBody::AddStamp {
                doc,
                page: 0,
                x: 0.0,
                y: 0.0,
                stamp: StampKind::Approved,
            },
            RequestBody::AddSignature {
                doc,
                page: 0,
                rect: [0.0; 4],
                color: [0; 4],
                mark: SignatureMark::Strokes {
                    width: 1.0,
                    height: 1.0,
                    line: 1.0,
                    strokes: Vec::new(),
                },
            },
            RequestBody::PlaceSignature {
                doc,
                page: 0,
                id: 1,
                rect: [0.0; 4],
            },
            RequestBody::UpdateAnnot {
                doc,
                page: 0,
                id: 1,
                text: None,
                color: None,
                dx: 0.0,
                dy: 0.0,
            },
            RequestBody::RemoveAnnot {
                doc,
                page: 0,
                id: 1,
            },
            RequestBody::RestoreAnnot {
                doc,
                page: 0,
                id: 1,
            },
            RequestBody::Author(AuthorRequest::Apply {
                doc,
                ops: Vec::new(),
            }),
            RequestBody::Pages(PagesRequest::Delete {
                doc,
                pages: vec![0],
            }),
            RequestBody::Pages(PagesRequest::Reorder {
                doc,
                order: vec![0],
            }),
            RequestBody::Pages(PagesRequest::Rotate {
                doc,
                pages: vec![0],
                turns: 1,
            }),
            RequestBody::Pages(PagesRequest::Crop {
                doc,
                pages: vec![0],
                margins: [0.0; 4],
            }),
            RequestBody::Pages(PagesRequest::SetBoxes {
                doc,
                pages: vec![0],
                boxes: vec![[0.0; 4]],
            }),
            RequestBody::Pages(PagesRequest::InsertBlank {
                doc,
                at: 0,
                width: 1.0,
                height: 1.0,
            }),
            RequestBody::Pages(PagesRequest::Restore { doc, snapshot: 1 }),
            RequestBody::Pages(PagesRequest::ImportEnd { doc, at: 0 }),
            RequestBody::Redact(partridge_protocol::RedactRequest::Scrub {
                doc,
                set: partridge_protocol::ScrubSet::DEFAULT,
            }),
            RequestBody::Redact(partridge_protocol::RedactRequest::Flatten {
                doc,
                spec: partridge_protocol::FlattenSpec {
                    pages: vec![0],
                    dpi: partridge_protocol::FLATTEN_DEFAULT_DPI,
                    gray: false,
                    burn: Vec::new(),
                    into_new: false,
                    drop_shared: false,
                },
            }),
            RequestBody::Edit(partridge_protocol::EditRequest::MoveImage {
                doc,
                page: 0,
                index: 0,
                token: 0,
                dx: 0.0,
                dy: 0.0,
            }),
            RequestBody::Edit(partridge_protocol::EditRequest::ResizeImage {
                doc,
                page: 0,
                index: 0,
                token: 0,
                rect: [0.0; 4],
            }),
            RequestBody::Edit(partridge_protocol::EditRequest::DeleteObject {
                doc,
                page: 0,
                index: 0,
                token: 0,
            }),
            RequestBody::Edit(partridge_protocol::EditRequest::ReplaceImageBegin {
                doc,
                page: 0,
                index: 0,
                token: 0,
                size: 1,
            }),
            RequestBody::Edit(partridge_protocol::EditRequest::ReplaceImageEnd { doc }),
            RequestBody::Redact(partridge_protocol::RedactRequest::Apply { doc, plan: 1 }),
        ];
        for body in &changes {
            assert!(pins_the_file(body), "{body:?}");
            // (The form designer looks after its own cache.)
            if !matches!(body, RequestBody::Author(_)) {
                assert!(changes_the_document(body), "{body:?}");
            }
        }
        let reads = [
            RequestBody::Render {
                doc,
                page: 0,
                width: 1,
                height: 1,
            },
            RequestBody::DocInfo { doc },
            RequestBody::SaveBegin { doc },
            RequestBody::Signatures { doc, now: 0 },
            RequestBody::FormInfo { doc },
            RequestBody::ListFormFields { doc, page: 0 },
            RequestBody::ListAnnots { doc, page: 0 },
            RequestBody::Author(AuthorRequest::Check { doc }),
            RequestBody::Pages(PagesRequest::ExportBegin {
                doc,
                pages: vec![0],
            }),
            RequestBody::Pages(PagesRequest::ImportBegin { doc, size: 1 }),
            RequestBody::Edit(partridge_protocol::EditRequest::ListObjects { doc, page: 0 }),
            RequestBody::Edit(partridge_protocol::EditRequest::ReplaceImageChunk {
                doc,
                offset: 0,
                data: Vec::new(),
            }),
            RequestBody::Edit(partridge_protocol::EditRequest::ReplaceImageAbort { doc }),
            RequestBody::Redact(partridge_protocol::RedactRequest::Survey { doc }),
            RequestBody::Redact(partridge_protocol::RedactRequest::Plan {
                doc,
                spec: partridge_protocol::PlanSpec {
                    marks: Vec::new(),
                    fill: [0; 3],
                    flatten_refused: false,
                    clear_shared_fields: false,
                    foreign: partridge_protocol::ForeignRedacts::Keep,
                },
            }),
            RequestBody::Close { doc },
        ];
        for body in &reads {
            assert!(!pins_the_file(body), "{body:?}");
        }
        // A plan of a redaction works on a copy: the document, what the designer kept of it and the
        // descriptions of its last fill stay; its apply puts another document in place.
        let plan = &reads[reads.len() - 2];
        assert!(
            !changes_the_document(plan) && keeps_fill_snapshots(plan),
            "{plan:?}"
        );
        assert!(!keeps_fill_snapshots(changes.last().unwrap()));
        // Listing the pictures of a page changes nothing, so what the designer kept stays.
        assert!(!changes_the_document(&RequestBody::Edit(
            partridge_protocol::EditRequest::ListObjects { doc, page: 0 }
        )));
    }

    #[test]
    fn version_file_is_read() {
        let text = "MAJOR=147\nMINOR=0\nBUILD=8125\nPATCH=0\n";
        assert_eq!(parse_pdfium_version(text).as_deref(), Some("PDFium 8125"));
        assert_eq!(parse_pdfium_version("nothing here"), None);
    }

    #[test]
    fn render_sizes_are_limited() {
        assert!(check_render_size(1200, 1600).is_ok());
        assert!(check_render_size(0, 10).is_err());
        assert!(check_render_size(10, 0).is_err());
        assert!(check_render_size(MAX_RENDER_SIDE + 1, 1).is_err());
        assert!(check_render_size(MAX_RENDER_SIDE, MAX_RENDER_SIDE).is_err());
        assert!(check_render_size(4000, 6000).is_ok());
    }

    #[test]
    fn broken_page_sizes_fall_back_to_letter() {
        assert_eq!(sane_size(100.0, 200.0).width, 100.0);
        for (w, h) in [
            (0.0, 10.0),
            (-1.0, 10.0),
            (f32::NAN, 10.0),
            (10.0, f32::INFINITY),
        ] {
            let s = sane_size(w, h);
            assert_eq!((s.width, s.height), (612.0, 792.0));
        }
        // A huge MediaBox is cut to what PDF allows.
        let huge = sane_size(1.0e9, 100.0);
        assert_eq!((huge.width, huge.height), (14_400.0, 100.0));
    }

    #[test]
    fn a_missing_library_makes_every_request_fail_clearly() {
        let mut engine = Engine::new(Path::new("/definitely/not/here"));
        let response = engine.handle(Request {
            id: 9,
            body: RequestBody::Hello {
                protocol_version: PROTOCOL_VERSION,
            },
        });
        assert_eq!(response.id, 9);
        assert!(matches!(
            response.body,
            ResponseBody::Error {
                code: ErrorCode::EngineUnavailable,
                ..
            }
        ));
    }
}
