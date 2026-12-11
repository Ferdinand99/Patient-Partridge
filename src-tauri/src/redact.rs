//! Redaction in the app process: what must be gone from a document's next save (the needles, the
//! regions and the scrub), the self-check of a file against it, the scrub of hidden data
//! ("Fjern skjulte data": the survey of what a document holds, and its removal), pages made
//! flat (an image of each page and nothing else), and the redaction of whole objects ("Sladd": a
//! plan of what marked regions take out, shown to the person, and its apply).
//!
//! The needles are secrets. They live in the memory of this process and of the engine, and nowhere
//! else: never in the window (an answer to it names kinds and counts, never a value), never in a
//! log or an error message (a `CheckSpec` shows only the kind and length of a needle). Every copy is
//! overwritten when it is dropped (`partridge_protocol::Needle`), as the signer's password is.
//!
//! A document's spec is held for the whole redaction session of that document: until the document
//! is closed or the person leaves redaction, not one save. Every save of it is checked against it,
//! an undo or a snapshot that brings content back cannot drop it, and a second redaction adds to it
//! (the union of the needles, the regions and the scrub). Signing a copy and copying pages out are
//! refused while a spec is held, because they write the document without the check. The redaction
//! engine (Plan and Apply) hands its spec to [`Redactions::put`].

use std::collections::HashMap;
use std::sync::Mutex;

use partridge_engine_client::{
    check_spec_ok, describe_unchecked, CheckRegion, CheckSpec, ClientError, EnginePool,
    FlattenReport, FlattenShared, FlattenSpec, Flattened, ForeignRedacts, Mark, MarkKind, PlanSpec,
    RedactPlan, SaveOptions, SaveOutcome, ScrubReport, ScrubSet, Verdict, FLATTEN_DPIS, MAX_MARKS,
};
use serde::Serialize;
use tauri::State;

use crate::{blocking, CommandError, Engine};

/// The spec of each document in a redaction session, by the handle of the document.
#[derive(Default)]
pub struct Redactions(Mutex<HashMap<u64, CheckSpec>>);

/// `spec` with `more` added: the needles and regions of both (each once), and both scrubs.
fn union(mut spec: CheckSpec, more: CheckSpec) -> CheckSpec {
    spec.scrub = spec.scrub.union(more.scrub);
    for n in &more.needles {
        if !spec.needles.contains(n) {
            spec.needles.push(n.clone());
        }
    }
    for r in more.regions {
        if !spec.regions.contains(&r) {
            spec.regions.push(r);
        }
    }
    spec
}

impl Redactions {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, CheckSpec>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds `spec` to what every save of `doc` is checked against, for the rest of its redaction
    /// session. Needles and regions that are held already are not added twice.
    ///
    /// The caller (the redaction engine, Task 7) must call `put` *before* it applies the redaction
    /// to the document: a save copies the spec when it starts, and signing and copying pages out
    /// check for a spec when they start, so a redaction applied before its `put` could be written
    /// in that window without the check.
    ///
    /// A spec that one check cannot carry is refused here, and the held spec stays as it was: the
    /// person is told before the redaction is applied, instead of every later save of the document
    /// failing. Each reason has its own code: `redaction_spec_full` (more needles or regions than
    /// one check carries; save, then redact further), `redaction_spec_empty` (nothing to look for)
    /// and `redaction_spec_invalid` (a text or a region the check cannot take).
    pub fn put(&self, doc: u64, spec: CheckSpec) -> Result<(), CommandError> {
        let mut all = self.lock();
        let merged = match all.get(&doc) {
            Some(held) => union(held.clone(), spec),
            None => spec,
        };
        if let Err(e) = check_spec_ok(&merged) {
            return Err(spec_refused(&merged, &e.to_string()));
        }
        all.insert(doc, merged);
        Ok(())
    }

    /// A copy of the spec of `doc`, for a check (the copy is overwritten when it is dropped).
    pub fn get(&self, doc: u64) -> Option<CheckSpec> {
        self.lock().get(&doc).cloned()
    }

    /// Ends the redaction session of `doc`: its document closed, or the person left redaction.
    /// A save never ends it.
    pub fn forget(&self, doc: u64) {
        self.lock().remove(&doc);
    }

    /// Whether `doc` is in a redaction session.
    pub fn holds(&self, doc: u64) -> bool {
        self.lock().contains_key(&doc)
    }

    /// Puts back what was held for `doc` before a `put` whose change did not happen (a scrub the
    /// engine refused, which left the document as it was).
    fn restore(&self, doc: u64, held: Option<CheckSpec>) {
        let mut all = self.lock();
        match held {
            Some(spec) => {
                all.insert(doc, spec);
            }
            None => {
                all.remove(&doc);
            }
        }
    }
}

/// The error of a spec that `check_spec_ok` refused, by its reason.
fn spec_refused(spec: &CheckSpec, why: &str) -> CommandError {
    if spec.is_empty() {
        CommandError {
            code: "redaction_spec_empty".into(),
            message: format!("the redaction has nothing to remove ({why})"),
        }
    } else if spec.needles.len() > partridge_protocol::MAX_NEEDLES
        || spec.regions.len() > partridge_protocol::MAX_CHECK_REGIONS
    {
        CommandError {
            code: "redaction_spec_full".into(),
            message: format!(
                "this redaction cannot be added to the ones already marked in the document ({why}); save the document first, then redact further"
            ),
        }
    } else {
        CommandError {
            code: "redaction_spec_invalid".into(),
            message: format!("the redaction cannot be checked ({why})"),
        }
    }
}

/// Refuses a write of `doc` that does not go through the self-check (signing a copy, copying
/// pages out) while the document is in a redaction session.
pub fn refuse_while_redacting(redactions: &Redactions, doc: u64) -> Result<(), CommandError> {
    if redactions.holds(doc) {
        return Err(CommandError {
            code: "redaction_pending".into(),
            message: "content of this document was removed or is marked to be removed, and every write of it is checked until it is closed; save it, close it and open the saved file to sign it or copy pages from it".into(),
        });
    }
    Ok(())
}

/// One kind of finding, for the window: where, what kind of needle, how often. Never a value.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FindingView {
    place: &'static str,
    kind: Option<&'static str>,
    count: u32,
}

/// The answer of a self-check, for the window.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CheckView {
    clean: bool,
    findings: Vec<FindingView>,
    /// Why the file could not be checked, in words, when it could not.
    unchecked: Option<&'static str>,
}

/// The window's view of a verdict.
pub fn view(verdict: &Verdict) -> CheckView {
    match verdict {
        Verdict::Clean => CheckView {
            clean: true,
            findings: Vec::new(),
            unchecked: None,
        },
        Verdict::Found(findings) => CheckView {
            clean: false,
            findings: findings
                .iter()
                .map(|f| FindingView {
                    place: f.place.name(),
                    kind: f.needle.map(|k| k.name()),
                    count: f.count,
                })
                .collect(),
            unchecked: None,
        },
        Verdict::CouldNotCheck(why) => CheckView {
            clean: false,
            findings: Vec::new(),
            unchecked: Some(describe_unchecked(*why)),
        },
    }
}

/// One place of a scrub, for the window: its name and how many things of it there are.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PlaceView {
    place: &'static str,
    count: u32,
}

/// A survey or the report of a scrub, for the window. Pages are counted from 1.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScrubView {
    counts: Vec<PlaceView>,
    /// The places every scrub takes out (the dialog shows them ticked and fixed).
    required: Vec<&'static str>,
    /// The places the dialog offers ticked.
    defaults: Vec<&'static str>,
    hidden_layers: u32,
    hidden_pages_total: u32,
    hidden_pages: Vec<u32>,
}

/// The window's view of a scrub report.
pub fn scrub_view(report: &ScrubReport) -> ScrubView {
    let names = |set: ScrubSet| set.places().filter_map(ScrubSet::name).collect();
    ScrubView {
        counts: report
            .counts
            .iter()
            .filter_map(|(p, c)| p.name().map(|place| PlaceView { place, count: *c }))
            .collect(),
        required: names(ScrubSet::REQUIRED),
        defaults: names(ScrubSet::DEFAULT),
        hidden_layers: report.hidden_layers,
        hidden_pages_total: report.hidden_pages_total,
        hidden_pages: report.hidden_pages.iter().map(|p| p + 1).collect(),
    }
}

/// The set of the places the window named, with those every scrub takes. An unknown name is
/// refused (the window and the app must agree on every place).
pub fn scrub_set(places: &[String]) -> Result<ScrubSet, CommandError> {
    let mut set = ScrubSet::REQUIRED;
    for p in places {
        match ScrubSet::from_name(p) {
            Some(one) => set = set.union(one),
            None => {
                return Err(CommandError {
                    code: "scrub_unknown_place".into(),
                    message: format!("the window asked to remove an unknown kind of data ({p})"),
                })
            }
        }
    }
    Ok(set)
}

/// What the document `doc` holds of each place of a scrub (with its changes), and its hidden layers.
#[tauri::command]
pub async fn scrub_survey(engine: State<'_, Engine>, doc: u64) -> Result<ScrubView, CommandError> {
    let pool = engine.0.clone();
    let report = blocking(move || pool.scrub_survey(doc)).await?;
    Ok(scrub_view(&report))
}

/// Takes the named places (and those every scrub takes) out of the document `doc`. From here on,
/// every save of the document is checked against them (the self-check of the save, which fails
/// closed): the spec is held before the engine changes the document, and given back as it was when
/// the engine refuses (the document is then as it was).
#[tauri::command]
pub async fn scrub_apply(
    engine: State<'_, Engine>,
    redactions: State<'_, Redactions>,
    doc: u64,
    places: Vec<String>,
) -> Result<ScrubView, CommandError> {
    let set = scrub_set(&places)?;
    let held = redactions.get(doc);
    redactions.put(
        doc,
        CheckSpec {
            scrub: set,
            ..CheckSpec::default()
        },
    )?;
    let pool = engine.0.clone();
    match blocking(move || pool.scrub(doc, set)).await {
        Ok(report) => Ok(scrub_view(&report)),
        Err(e) => {
            redactions.restore(doc, held);
            Err(e)
        }
    }
}

/// What a flatten did, for the window.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FlattenView {
    pages: u32,
    lowered: u32,
    lowest_dpi: u16,
    text_pages: u32,
    links: u32,
    annotations: u32,
    fields: u32,
    structure: bool,
    scrub: ScrubView,
    /// Set when nothing was made flat: pages that stay (or annotations on them) draw what the
    /// pages drew. The window offers to make them flat too, or to take the annotations out.
    #[serde(skip_serializing_if = "Option::is_none")]
    shared: Option<SharedView>,
}

/// Pages that stay (from 0), and pages with annotations, that draw what the pages to make flat
/// drew.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SharedView {
    pages: Vec<u32>,
    annotation_pages: Vec<u32>,
}

pub fn flatten_view(report: &FlattenReport) -> FlattenView {
    FlattenView {
        pages: report.pages,
        lowered: report.lowered,
        lowest_dpi: report.lowest_dpi,
        text_pages: report.text_pages,
        links: report.links,
        annotations: report.annotations,
        fields: report.fields,
        structure: report.structure,
        scrub: scrub_view(&report.scrub),
        shared: None,
    }
}

/// The answer of a flatten that changed nothing because pages that stay share what the pages drew.
pub fn shared_view(shared: &FlattenShared) -> FlattenView {
    FlattenView {
        shared: Some(SharedView {
            pages: shared.pages.clone(),
            annotation_pages: shared.annotation_pages.clone(),
        }),
        ..flatten_view(&FlattenReport::default())
    }
}

/// The spec of a flatten the window asked for: pages counted from 0, a resolution of the list, and
/// for a new document (`into_new`) every page. A protected document becomes a copy without its
/// password only when the person said yes (`allow_unprotected`); otherwise the code
/// `flatten_unprotected` asks for that.
pub fn flatten_spec(
    pages: Vec<u32>,
    dpi: u16,
    gray: bool,
    into_new: bool,
    protected: impl FnOnce() -> bool,
    allow_unprotected: bool,
) -> Result<FlattenSpec, CommandError> {
    if into_new && !allow_unprotected && protected() {
        return Err(CommandError {
            code: "flatten_unprotected".into(),
            message: "the document is protected by a password, and its flat copy would not be"
                .into(),
        });
    }
    let spec = FlattenSpec {
        pages: if into_new { Vec::new() } else { pages },
        dpi,
        gray,
        burn: Vec::new(),
        into_new,
        drop_shared: false,
    };
    if !FLATTEN_DPIS.contains(&dpi) || !spec.is_valid() {
        return Err(CommandError {
            code: "flatten_invalid".into(),
            message: "the pages or the resolution to make flat cannot be used".into(),
        });
    }
    Ok(spec)
}

/// Makes pages of `doc` flat: each becomes an image of itself as it is shown, and nothing else
/// (or, with `into_new`, the document becomes a new one of the images of all its pages). Every
/// later save of the document is held to the self-check of what the flatten removed with it (the
/// scrub every flatten runs): the spec is held before the engine changes the document, and given
/// back as it was when the engine refuses (the document is then as it was).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn flatten_pages(
    engine: State<'_, Engine>,
    redactions: State<'_, Redactions>,
    doc: u64,
    pages: Vec<u32>,
    dpi: u16,
    gray: bool,
    into_new: bool,
    allow_unprotected: bool,
    drop_shared: bool,
) -> Result<FlattenView, CommandError> {
    let pool = engine.0.clone();
    let protected = if into_new && !allow_unprotected {
        let check = pool.clone();
        blocking(move || Ok(check.is_protected(doc))).await?
    } else {
        false
    };
    let mut spec = flatten_spec(pages, dpi, gray, into_new, || protected, allow_unprotected)?;
    spec.drop_shared = drop_shared;
    let held = redactions.get(doc);
    let burn = spec.burn.clone();
    redactions.put(doc, flatten_check(&burn, false))?;
    let copy = pool.clone();
    match blocking(move || pool.flatten(doc, spec)).await {
        Ok(Flattened::Shared(shared)) => {
            // Nothing was changed: the document is held to what it was held to before.
            redactions.restore(doc, held);
            Ok(shared_view(&shared))
        }
        Ok(Flattened::Done(report)) => {
            if report.structure {
                // The flatten took the structure tree too: every later save is checked for it. The
                // spec held already carries the rest, so adding this one cannot be refused for its
                // size; were it refused, the engine still scrubs the tree out of every save.
                let _ = redactions.put(doc, flatten_check(&burn, true));
            }
            if into_new {
                // A new document, with no file of its own: a save asks for a name, and never
                // replaces the protected file the copy was made from unasked.
                copy.make_untitled(doc);
            }
            Ok(flatten_view(&report))
        }
        Err(e) => {
            redactions.restore(doc, held);
            Err(e)
        }
    }
}

/// What every save of a document is checked against after pages of it were made flat: the places
/// every flatten scrubs (and the structure tree, when the flatten took it), and the boxes burned.
pub fn flatten_check(burn: &[CheckRegion], structure: bool) -> CheckSpec {
    CheckSpec {
        scrub: if structure {
            ScrubSet::REQUIRED.union(ScrubSet::STRUCTURE)
        } else {
            ScrubSet::REQUIRED
        },
        regions: burn.to_vec(),
        ..CheckSpec::default()
    }
}

/// Saves `doc` (to `target`, or to its own file), with the new file checked against `spec` before
/// it is put in place when there is one (step 4b of the save). Every save of a document that has a
/// spec goes this way, so that nothing that was to be removed is saved unchecked; the spec stays
/// held after the save.
pub fn save_checked(
    pool: &EnginePool,
    doc: u64,
    target: Option<&std::path::Path>,
    options: SaveOptions,
    spec: Option<CheckSpec>,
) -> Result<SaveOutcome, ClientError> {
    match (target, spec) {
        (Some(t), Some(spec)) => pool.save_as_checked(doc, t, options, &spec),
        (None, Some(spec)) => pool.save_checked(doc, options, &spec),
        (Some(t), None) => pool.save_as(doc, t, options),
        (None, None) => pool.save(doc, options),
    }
}

/// Checks the file of `doc` as it is on the disk against the spec the app holds for it. The
/// window gets kinds and counts; the needles stay here.
#[tauri::command]
pub async fn redaction_check(
    engine: State<'_, Engine>,
    redactions: State<'_, Redactions>,
    doc: u64,
) -> Result<CheckView, CommandError> {
    let Some(spec) = redactions.get(doc) else {
        return Err(CommandError {
            code: "redaction_nothing_to_check".into(),
            message: "nothing of this document is marked to be removed".into(),
        });
    };
    let pool = engine.0.clone();
    let verdict = blocking(move || pool.self_check(doc, spec)).await?;
    Ok(view(&verdict))
}

/// The spec of the last plan of each document, held here (never in the window) until it is
/// applied or another plan is made, by the handle of the document and the id of the plan.
/// The documents a plan was applied to are kept too: they are saved to a new file only (V4).
#[derive(Default)]
pub struct Plans(
    Mutex<HashMap<u64, (u64, CheckSpec)>>,
    Mutex<std::collections::HashSet<u64>>,
);

impl Plans {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, (u64, CheckSpec)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn applied(&self) -> std::sync::MutexGuard<'_, std::collections::HashSet<u64>> {
        self.1.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether a redaction was applied to `doc`: it has no file of its own any more.
    pub fn was_applied(&self, doc: u64) -> bool {
        self.applied().contains(&doc)
    }

    fn keep(&self, doc: u64, id: u64, spec: CheckSpec) {
        self.lock().insert(doc, (id, spec));
    }

    /// The spec of plan `id` of `doc`, taken out (a plan is applied once).
    fn take(&self, doc: u64, id: u64) -> Option<CheckSpec> {
        let mut all = self.lock();
        match all.get(&doc) {
            Some((held, _)) if *held == id => all.remove(&doc).map(|(_, spec)| spec),
            _ => None,
        }
    }

    /// A new plan is made: the last one goes.
    fn drop_plan(&self, doc: u64) {
        self.lock().remove(&doc);
    }

    /// The document closed: its plan goes, and what was applied to it.
    pub fn forget(&self, doc: u64) {
        self.lock().remove(&doc);
        self.applied().remove(&doc);
    }
}

/// A mark from the window: a page from 0 and a box on the page as it is drawn (`[left, top,
/// right, bottom]` in points from the top left).
#[derive(Debug, serde::Deserialize, Clone, Copy, PartialEq)]
pub struct MarkView {
    pub page: u32,
    pub rect: [f32; 4],
}

/// One thing a plan takes out, for the window (pages from 1).
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ItemView {
    page: u32,
    kind: &'static str,
    rect: [f32; 4],
}

/// A refused page, for the window (from 1), and why.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RefusalView {
    page: u32,
    why: &'static str,
}

/// A plan, for the window: what goes, what is refused, what stays elsewhere, and its check. Never a
/// needle: the window learns kinds, boxes and counts.
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlanView {
    /// The id to apply it with (a number the window gives back; it says nothing of the content).
    id: String,
    applies: bool,
    items: Vec<ItemView>,
    flattened: Vec<u32>,
    refusals: Vec<RefusalView>,
    also_on: Vec<u32>,
    /// The boxes of the places those pages still show it (text, images), to mark them too.
    also_marks: Vec<ItemView>,
    /// The tags of the document (its structure tree) go too: they held what goes, or a page is
    /// made flat.
    structure: bool,
    check: CheckView,
}

fn item_view(i: &partridge_engine_client::PlanItem) -> ItemView {
    ItemView {
        page: i.page + 1,
        kind: i.kind.name(),
        rect: i.rect,
    }
}

/// The window's view of a plan.
pub fn plan_view(plan: &RedactPlan) -> PlanView {
    PlanView {
        id: plan.id.to_string(),
        applies: plan.applies(),
        items: plan.items.iter().map(item_view).collect(),
        flattened: plan.flattened.iter().map(|p| p + 1).collect(),
        refusals: plan
            .refusals
            .iter()
            .map(|r| RefusalView {
                page: r.page + 1,
                why: r.why.name(),
            })
            .collect(),
        also_on: plan.also_on.iter().map(|p| p + 1).collect(),
        also_marks: plan.also_marks.iter().map(item_view).collect(),
        structure: plan.structure,
        check: view(&plan.verdict),
    }
}

/// The answer of the window to the redaction marks another program left in the document:
/// `"keep"` (the plan is refused while there are any), `"apply"` or `"remove"`.
fn foreign_answer(answer: &str) -> Option<ForeignRedacts> {
    match answer {
        "keep" => Some(ForeignRedacts::Keep),
        "apply" => Some(ForeignRedacts::Apply),
        "remove" => Some(ForeignRedacts::Remove),
        _ => None,
    }
}

/// The plan the window asked for: its marks (pages from 0, boxes as drawn), the colour of the
/// boxes, and the answers to what a first plan refused.
pub fn plan_spec(
    marks: &[MarkView],
    fill: [u8; 3],
    flatten_refused: bool,
    clear_shared_fields: bool,
    foreign: &str,
) -> Result<PlanSpec, CommandError> {
    let invalid = || CommandError {
        code: "redact_invalid".into(),
        message: "the marked regions cannot be used".into(),
    };
    let foreign = foreign_answer(foreign).ok_or_else(invalid)?;
    let spec = PlanSpec {
        marks: marks
            .iter()
            .map(|m| Mark {
                page: m.page,
                rect: m.rect,
                kind: MarkKind::Objects,
                drawn: true,
            })
            .collect(),
        fill,
        flatten_refused,
        clear_shared_fields,
        foreign,
    };
    if marks.len() > MAX_MARKS || !spec.is_valid() {
        return Err(invalid());
    }
    Ok(spec)
}

/// Makes every mark of `spec` one of kind partial: of a line of text only the marked letters go,
/// of a picture only its pixels under the mark, where the engine can take part of them (everything
/// else a mark touches still goes whole).
pub fn partial_marks(spec: &mut PlanSpec) {
    for m in &mut spec.marks {
        m.kind = MarkKind::Partial;
    }
}

/// Works out what the marked regions of `doc` take out, on a copy of it (nothing changes). The
/// window gets what goes and what is refused; the needles of the plan stay here.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn redact_plan(
    engine: State<'_, Engine>,
    plans: State<'_, Plans>,
    doc: u64,
    marks: Vec<MarkView>,
    fill: [u8; 3],
    flatten_refused: bool,
    clear_shared_fields: bool,
    foreign: String,
    partial: bool,
) -> Result<PlanView, CommandError> {
    let mut spec = plan_spec(&marks, fill, flatten_refused, clear_shared_fields, &foreign)?;
    if partial {
        partial_marks(&mut spec);
    }
    let pool = engine.0.clone();
    plans.drop_plan(doc);
    let plan = blocking(move || pool.redact_plan(doc, spec)).await?;
    let view = plan_view(&plan);
    if plan.applies() {
        plans.keep(doc, plan.id, plan.spec);
    }
    Ok(view)
}

/// What an apply took out, for the window.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppliedView {
    objects: u32,
    annotations: u32,
    flattened: u32,
    structure: bool,
}

/// Applies the plan `id` of `doc`. Its spec is held for every later save of the document before the
/// engine changes anything (see [`Redactions::put`]), and given back as it was when the engine
/// refuses (the document is then as it was). A redacted document is always saved to a new file
/// (V4): it has no file of its own from now on, so a save asks for a name, which starts as
/// "<name> (redacted).pdf", and the original is never written over.
#[tauri::command]
pub async fn redact_apply(
    engine: State<'_, Engine>,
    plans: State<'_, Plans>,
    redactions: State<'_, Redactions>,
    doc: u64,
    id: String,
) -> Result<AppliedView, CommandError> {
    let stale = || CommandError {
        code: "redact_stale".into(),
        message: "the document changed since the redaction was planned; plan it again".into(),
    };
    let id: u64 = id.parse().map_err(|_| stale())?;
    let Some(spec) = plans.take(doc, id) else {
        return Err(stale());
    };
    let held = redactions.get(doc);
    redactions.put(doc, spec)?;
    let pool = engine.0.clone();
    let copy = pool.clone();
    match blocking(move || pool.redact_apply(doc, id)).await {
        Ok(a) => {
            copy.make_untitled(doc);
            plans.applied().insert(doc);
            Ok(AppliedView {
                objects: a.objects,
                annotations: a.annotations,
                flattened: a.flattened,
                structure: a.structure,
            })
        }
        Err(e) => {
            redactions.restore(doc, held);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use partridge_engine_client::{Finding, Needle, NeedleKind, Place, SaveError, Unchecked};

    const SECRET: &str = "Ola Nordmann";

    #[test]
    fn the_window_sees_what_a_plan_takes_and_never_a_needle() {
        use partridge_engine_client::{ItemKind, PageRefusal, PlanItem, Refusal};
        let plan = RedactPlan {
            id: 0x1_0000_0003,
            items: vec![PlanItem {
                page: 0,
                kind: ItemKind::Text,
                rect: [1.0, 2.0, 3.0, 4.0],
            }],
            flattened: vec![2],
            refusals: vec![PageRefusal {
                page: 1,
                why: Refusal::HiddenLayer,
            }],
            also_on: vec![3],
            also_marks: vec![PlanItem {
                page: 3,
                kind: ItemKind::Text,
                rect: [5.0, 6.0, 7.0, 8.0],
            }],
            structure: true,
            verdict: Verdict::Clean,
            spec: spec(),
        };
        let v = plan_view(&plan);
        assert_eq!(v.id, "4294967299");
        assert!(!v.applies);
        assert_eq!(v.items[0].page, 1);
        assert_eq!(v.items[0].kind, "text");
        assert_eq!(v.flattened, vec![3]);
        assert_eq!(v.refusals[0].why, "hidden_layer");
        assert_eq!(v.refusals[0].page, 2);
        assert_eq!(v.also_on, vec![4]);
        assert_eq!(v.also_marks[0].page, 4);
        assert_eq!(v.also_marks[0].rect, [5.0, 6.0, 7.0, 8.0]);
        assert!(v.structure);
        let json = serde_json::to_string(&v).unwrap();
        assert!(!json.contains(SECRET), "{json}");
    }

    #[test]
    fn a_plan_is_asked_for_with_boxes_as_drawn_and_broken_marks_are_refused() {
        let ok = plan_spec(
            &[MarkView {
                page: 0,
                rect: [10.0, 20.0, 30.0, 40.0],
            }],
            [0, 0, 0],
            true,
            false,
            "keep",
        )
        .unwrap();
        assert!(ok.marks[0].drawn);
        assert!(ok.flatten_refused && !ok.clear_shared_fields);
        assert_eq!(ok.foreign, ForeignRedacts::Keep);
        let mark = [MarkView {
            page: 0,
            rect: [10.0, 20.0, 30.0, 40.0],
        }];
        for (answer, want) in [
            ("apply", ForeignRedacts::Apply),
            ("remove", ForeignRedacts::Remove),
        ] {
            assert_eq!(
                plan_spec(&mark, [0, 0, 0], false, false, answer)
                    .unwrap()
                    .foreign,
                want
            );
        }
        assert!(plan_spec(&mark, [0, 0, 0], false, false, "apply-all").is_err());
        for bad in [[30.0, 20.0, 10.0, 40.0], [f32::NAN, 0.0, 1.0, 1.0]] {
            assert_eq!(
                plan_spec(
                    &[MarkView { page: 0, rect: bad }],
                    [0, 0, 0],
                    false,
                    false,
                    "keep"
                )
                .unwrap_err()
                .code,
                "redact_invalid"
            );
        }
        assert!(plan_spec(&[], [0, 0, 0], false, false, "keep").is_err());
        // The choice of only what lies under the marks makes every mark one of kind partial.
        let mut spec = plan_spec(&mark, [0, 0, 0], false, false, "keep").unwrap();
        assert_eq!(spec.marks[0].kind, MarkKind::Objects);
        partial_marks(&mut spec);
        assert!(spec.marks.iter().all(|m| m.kind == MarkKind::Partial));
    }

    #[test]
    fn a_plan_is_applied_once_and_only_the_last_one() {
        let plans = Plans::default();
        plans.keep(1, 7, spec());
        assert!(plans.take(1, 6).is_none());
        assert!(plans.take(1, 7).is_some());
        assert!(plans.take(1, 7).is_none());
        plans.keep(1, 8, spec());
        plans.drop_plan(1);
        assert!(plans.take(1, 8).is_none());
        plans.applied().insert(1);
        assert!(plans.was_applied(1));
        plans.forget(1);
        assert!(!plans.was_applied(1));
    }

    fn spec() -> CheckSpec {
        CheckSpec {
            needles: vec![Needle::text(NeedleKind::Field, SECRET)],
            ..CheckSpec::default()
        }
    }

    #[test]
    fn the_window_gets_the_places_of_a_scrub_by_name_with_pages_from_one() {
        let mut r = ScrubReport::default();
        r.add(ScrubSet::INFO, 2);
        r.add(ScrubSet::THUMBNAILS, 1);
        r.hidden_layers = 1;
        r.hidden_pages_total = 1;
        r.hidden_pages = vec![0];
        let json = serde_json::to_string(&scrub_view(&r)).unwrap();
        assert!(json.starts_with(r#"{"counts":[{"place":"info","count":2},{"place":"thumbnails","count":1}],"required":["#), "{json}");
        assert!(
            json.ends_with(r#""hiddenLayers":1,"hiddenPagesTotal":1,"hiddenPages":[1]}"#),
            "{json}"
        );
        let v = scrub_view(&r);
        assert!(v.required.contains(&"scripts") && !v.required.contains(&"form"));
        assert!(v.defaults.contains(&"info") && !v.defaults.contains(&"field_values"));
    }

    #[test]
    fn a_scrub_takes_what_it_must_and_refuses_unknown_places() {
        let set = scrub_set(&["info".into(), "form".into()]).unwrap();
        assert!(set.contains(ScrubSet::INFO) && set.contains(ScrubSet::FORM));
        assert!(set.contains(ScrubSet::REQUIRED));
        assert_eq!(scrub_set(&[]).unwrap(), ScrubSet::REQUIRED);
        let e = scrub_set(&["everything".into()]).unwrap_err();
        assert_eq!(e.code, "scrub_unknown_place");
    }

    #[test]
    fn a_refused_scrub_leaves_what_was_held() {
        let r = Redactions::default();
        r.put(1, spec()).unwrap();
        let held = r.get(1);
        r.put(
            1,
            CheckSpec {
                scrub: ScrubSet::ALL,
                ..CheckSpec::default()
            },
        )
        .unwrap();
        r.restore(1, held);
        assert_eq!(r.get(1).unwrap().scrub, ScrubSet::NONE);
        r.restore(2, None);
        assert!(!r.holds(2));
    }

    #[test]
    fn the_window_gets_kinds_and_counts_and_never_a_needle() {
        let found = Verdict::Found(vec![Finding {
            place: Place::FormField,
            needle: Some(NeedleKind::Field),
            count: 2,
        }]);
        let json = serde_json::to_string(&view(&found)).unwrap();
        assert_eq!(
            json,
            r#"{"clean":false,"findings":[{"place":"form_field","kind":"field","count":2}],"unchecked":null}"#
        );
        let json =
            serde_json::to_string(&view(&Verdict::CouldNotCheck(Unchecked::Encrypted))).unwrap();
        assert!(json.contains("encrypted"));
        assert!(view(&Verdict::Clean).clean);
    }

    #[test]
    fn an_error_of_a_checked_save_holds_no_needle() {
        // What the window gets for a save the self-check refused: the code and the kinds.
        for err in [
            SaveError::RedactionLeft(vec![Finding {
                place: Place::PageText,
                needle: Some(NeedleKind::Text),
                count: 1,
            }]),
            SaveError::RedactionUnchecked(Unchecked::Image),
        ] {
            let command = CommandError::from(ClientError::Save(err));
            let shown = format!("{} {}", command.code, command.message);
            assert!(command.code.starts_with("save_redaction_"));
            assert!(!shown.contains(SECRET));
        }
    }

    #[test]
    fn a_flatten_is_asked_for_as_the_engine_takes_it() {
        let spec = flatten_spec(vec![0, 2], 150, true, false, || true, false).unwrap();
        assert_eq!(spec.pages, vec![0, 2]);
        assert!(spec.gray && !spec.into_new && spec.burn.is_empty());
        // A resolution off the list, no pages, a page twice: refused.
        for (pages, dpi) in [(vec![0], 120), (vec![], 150), (vec![1, 1], 150)] {
            let e = flatten_spec(pages, dpi, false, false, || false, false).unwrap_err();
            assert_eq!(e.code, "flatten_invalid");
        }
        // A new document takes every page, and from a protected one only with a yes.
        let e = flatten_spec(vec![3], 150, false, true, || true, false).unwrap_err();
        assert_eq!(e.code, "flatten_unprotected");
        let spec = flatten_spec(vec![3], 150, false, true, || true, true).unwrap();
        assert!(spec.into_new && spec.pages.is_empty());
        let spec = flatten_spec(vec![], 100, false, true, || false, false).unwrap();
        assert!(spec.into_new);
    }

    /// After a flatten that took the structure tree, every later save is checked for the tree as
    /// well; the regions burned stay held with it.
    #[test]
    fn a_flatten_that_took_the_tags_holds_every_save_to_them() {
        let burn = vec![CheckRegion {
            page: 0,
            rect: [10.0, 10.0, 50.0, 50.0],
            fill: [0, 0, 0],
        }];
        let r = Redactions::default();
        r.put(1, flatten_check(&burn, false)).unwrap();
        assert_eq!(r.get(1).unwrap().scrub, ScrubSet::REQUIRED);
        r.put(1, flatten_check(&burn, true)).unwrap();
        let held = r.get(1).unwrap();
        assert!(held.scrub.contains(ScrubSet::STRUCTURE));
        assert!(held.scrub.contains(ScrubSet::REQUIRED));
        assert_eq!(held.regions.len(), 1);
    }

    #[test]
    fn the_window_hears_which_pages_share_what_a_flatten_would_take() {
        let view = shared_view(&FlattenShared {
            pages: vec![1, 3],
            annotation_pages: vec![2],
        });
        let json = serde_json::to_string(&view).unwrap();
        assert!(
            json.ends_with(r#""shared":{"pages":[1,3],"annotationPages":[2]}}"#),
            "{json}"
        );
        assert!(json.starts_with(r#"{"pages":0,"#), "{json}");
        // A flatten that was done says nothing of sharing.
        let done = serde_json::to_string(&flatten_view(&FlattenReport::default())).unwrap();
        assert!(!done.contains("shared"), "{done}");
    }

    #[test]
    fn the_window_gets_what_a_flatten_did() {
        let report = FlattenReport {
            pages: 2,
            lowered: 1,
            lowest_dpi: 117,
            text_pages: 2,
            links: 3,
            annotations: 1,
            fields: 4,
            structure: true,
            scrub: ScrubReport::default(),
        };
        let json = serde_json::to_string(&flatten_view(&report)).unwrap();
        assert!(
            json.starts_with(r#"{"pages":2,"lowered":1,"lowestDpi":117,"textPages":2,"links":3,"annotations":1,"fields":4,"structure":true,"scrub":{"#),
            "{json}"
        );
    }

    #[test]
    fn a_spec_is_kept_per_document_and_forgotten() {
        let r = Redactions::default();
        assert!(r.get(1).is_none());
        r.put(1, spec()).unwrap();
        let copy = r.get(1).unwrap();
        assert_eq!(copy.needles[0].as_text(), Some(SECRET));
        // The state never shows a needle in its debug form either.
        assert!(!format!("{:?}", r.0.lock().unwrap()).contains(SECRET));
        r.forget(1);
        assert!(r.get(1).is_none());
    }

    #[test]
    fn a_spec_is_held_for_the_whole_session_and_grows() {
        let r = Redactions::default();
        r.put(1, spec()).unwrap();
        // A copy for a save does not take it away: a second save is checked as well.
        let first = r.get(1).unwrap();
        drop(first);
        assert!(r.get(1).is_some());
        // A second redaction while a save runs adds to it; nothing is lost.
        let more = CheckSpec {
            needles: vec![Needle::text(NeedleKind::Text, "Kari")],
            scrub: partridge_engine_client::ScrubSet::INFO,
            ..CheckSpec::default()
        };
        r.put(1, more).unwrap();
        r.put(1, spec()).unwrap();
        let held = r.get(1).unwrap();
        assert_eq!(held.needles.len(), 2);
        assert!(held.scrub.contains(partridge_engine_client::ScrubSet::INFO));
        // Another document is not in a session.
        assert!(!r.holds(2));
    }

    #[test]
    fn signing_and_copying_pages_out_are_refused_while_a_spec_is_held() {
        let r = Redactions::default();
        assert!(refuse_while_redacting(&r, 1).is_ok());
        r.put(1, spec()).unwrap();
        let err = refuse_while_redacting(&r, 1).unwrap_err();
        assert_eq!(err.code, "redaction_pending");
        assert!(!err.message.contains(SECRET));
        r.forget(1);
        assert!(refuse_while_redacting(&r, 1).is_ok());
    }
    #[test]
    fn a_redaction_that_would_go_past_the_caps_is_refused_when_it_is_put() {
        let r = Redactions::default();
        let one = |i: usize| CheckSpec {
            needles: vec![Needle::text(NeedleKind::Text, &format!("name {i}"))],
            ..CheckSpec::default()
        };
        let mut first_refused = None;
        for i in 0..300 {
            if let Err(e) = r.put(1, one(i)) {
                assert_eq!(e.code, "redaction_spec_full");
                assert!(!e.message.contains("name "), "{}", e.message);
                first_refused = Some(i);
                break;
            }
        }
        // As many as one check carries, and not one more.
        assert_eq!(first_refused, Some(256));
        assert_eq!(r.get(1).unwrap().needles.len(), 256);
        // A needle that is held already adds nothing, so it is taken.
        assert!(r.put(1, one(3)).is_ok());
        assert_eq!(r.get(1).unwrap().needles.len(), 256);
    }

    #[test]
    fn each_refusal_of_a_spec_has_its_own_code() {
        let r = Redactions::default();
        // Nothing to look for.
        let e = r.put(1, CheckSpec::default()).unwrap_err();
        assert_eq!(e.code, "redaction_spec_empty");
        // A text the check cannot take (blank).
        let blank = CheckSpec {
            needles: vec![Needle::text(NeedleKind::Text, "   ")],
            ..CheckSpec::default()
        };
        let e = r.put(1, blank).unwrap_err();
        assert_eq!(e.code, "redaction_spec_invalid");
        // A region that is no box.
        let flat = CheckSpec {
            regions: vec![partridge_protocol::CheckRegion {
                page: 0,
                rect: [10.0, 10.0, 10.0, 20.0],
                fill: [0, 0, 0],
            }],
            ..CheckSpec::default()
        };
        let e = r.put(1, flat).unwrap_err();
        assert_eq!(e.code, "redaction_spec_invalid");
        assert!(r.get(1).is_none());
    }
}
