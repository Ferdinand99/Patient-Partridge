//! What a dictionary is: an annotation, a widget, a form field, an action. One answer for the scrub
//! of the engine (which takes keys out by what a dictionary is), the self-check (which looks for
//! what the scrub takes out) and the verifier, so that the three cannot disagree on a dictionary.
//!
//! The rules lean to "it is one": a dictionary that a reader could draw as an annotation, fill as a
//! field or run as an action is taken for one, also when it is not written the way the
//! specification asks (a `/Type` other than `/Annot`, no `/Rect`, no `/Parent`).

use crate::pdfobj::Obj;

/// A dictionary as the classifier reads it: the name value of a key, and whether a key is there.
pub trait DictView {
    /// The value of `key` (without the slash) when it is a name, as bytes.
    fn name_of(&self, key: &str) -> Option<&[u8]>;
    /// Whether `key` is there with a value other than null.
    fn has(&self, key: &str) -> bool;
}

impl DictView for Obj {
    fn name_of(&self, key: &str) -> Option<&[u8]> {
        self.get(key).and_then(Obj::name).map(str::as_bytes)
    }

    fn has(&self, key: &str) -> bool {
        self.get(key).is_some_and(|v| *v != Obj::Null)
    }
}

/// The subtypes of annotations.
pub const ANNOT_SUBTYPES: [&str; 28] = [
    "Text",
    "Link",
    "FreeText",
    "Line",
    "Square",
    "Circle",
    "Polygon",
    "PolyLine",
    "Highlight",
    "Underline",
    "Squiggly",
    "StrikeOut",
    "Stamp",
    "Caret",
    "Ink",
    "Popup",
    "FileAttachment",
    "Sound",
    "Movie",
    "Widget",
    "Screen",
    "PrinterMark",
    "TrapNet",
    "Watermark",
    "3D",
    "Redact",
    "RichMedia",
    "Projection",
];

/// The types of actions (`/S`).
pub const ACTION_TYPES: [&str; 21] = [
    "GoTo",
    "GoToR",
    "GoToE",
    "GoToDp",
    "Launch",
    "Thread",
    "URI",
    "Sound",
    "Movie",
    "Hide",
    "Named",
    "SubmitForm",
    "ResetForm",
    "ImportData",
    "SetOCGState",
    "Rendition",
    "Trans",
    "GoTo3DView",
    "JavaScript",
    "RichMediaExecute",
    "ECMAScript",
];

/// Actions that name form fields (by reference or by their name): they keep a field reachable, or
/// its name, when the form goes.
pub const FIELD_ACTIONS: [&str; 4] = ["ResetForm", "SubmitForm", "Hide", "ImportData"];

fn is(d: &impl DictView, key: &str, value: &str) -> bool {
    d.name_of(key) == Some(value.as_bytes())
}

/// The subtype of an annotation, when `d` is one.
pub fn annotation_subtype(d: &impl DictView) -> Option<&str> {
    let sub = d.name_of("Subtype")?;
    let sub = ANNOT_SUBTYPES
        .iter()
        .find(|s| s.as_bytes() == sub)
        .copied()?;
    let drawn =
        d.has("Rect") || is(d, "Type", "Annot") || sub == "Widget" || d.has("AP") || d.has("P");
    drawn.then_some(sub)
}

/// An annotation: a subtype of one, and a rectangle, an appearance, a page, the type of one, or the
/// subtype of a widget. Its `/Type` is not looked at further: PDFium draws `/Type /Annotation`.
pub fn is_annotation(d: &impl DictView) -> bool {
    annotation_subtype(d).is_some()
}

pub fn is_widget(d: &impl DictView) -> bool {
    annotation_subtype(d) == Some("Widget")
}

/// A form field, or a widget (which may be its field too). An annotation that is not a widget is
/// none (a pop-up has a `/Parent`), and neither is a dictionary of another type (a page tree node
/// has `/Kids` and `/Parent`, a bead `/T` and `/V`). A node of the field tree is a field when it has
/// a field type, or a name or a parent with kids or a value (a node without a name that holds a value
/// is a field too: readers fill it).
pub fn is_field(d: &impl DictView) -> bool {
    if is_annotation(d) {
        return is_widget(d);
    }
    if d.name_of("Type").is_some_and(|t| t != b"Annot") {
        return false;
    }
    let holds = d.has("Kids") || d.has("V") || d.has("DV");
    d.has("FT") || (d.has("T") && (holds || d.has("Parent"))) || (d.has("Parent") && holds)
}

/// The type of an action (`/S`), when `d` is one: a type of the specification and no subtype. Its
/// `/Type` is not looked at, but for the elements of the structure tree (whose `/S` is a role).
pub fn action_type(d: &impl DictView) -> Option<&str> {
    let s = d.name_of("S")?;
    if d.has("Subtype") || is(d, "Type", "StructElem") {
        return None;
    }
    ACTION_TYPES.iter().find(|a| a.as_bytes() == s).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdfobj::parse;

    fn d(text: &str) -> Obj {
        parse(text.as_bytes(), 0).unwrap().0
    }

    #[test]
    fn annotations_are_what_a_reader_draws() {
        assert!(is_annotation(&d("<< /Subtype /Text /Rect [0 0 1 1] >>")));
        assert!(is_annotation(&d(
            "<< /Type /Annotation /Subtype /Text /Rect [0 0 1 1] >>"
        )));
        assert!(is_annotation(&d("<< /Subtype /Widget /FT /Tx /T (a) >>")));
        assert!(is_widget(&d("<< /Subtype /Widget >>")));
        assert!(!is_annotation(&d("<< /Subtype /Image /Width 1 >>")));
        assert!(!is_annotation(&d("<< /Subtype /Text >>")));
    }

    #[test]
    fn fields_are_found_without_names_types_or_rectangles() {
        assert!(is_field(&d("<< /FT /Tx /T (a) >>")));
        assert!(is_field(&d("<< /Parent 3 0 R /V (x) /Kids [4 0 R] >>")));
        assert!(is_field(&d("<< /T (a) /Kids [4 0 R] >>")));
        assert!(is_field(&d("<< /Subtype /Widget /P 3 0 R >>")));
        // A pop-up, a page tree node, a bead, an outline item: none.
        assert!(!is_field(&d(
            "<< /Subtype /Popup /Rect [0 0 1 1] /Parent 3 0 R >>"
        )));
        assert!(!is_field(&d(
            "<< /Type /Pages /Kids [3 0 R] /Parent 2 0 R >>"
        )));
        assert!(!is_field(&d("<< /Type /Bead /T 3 0 R /V 4 0 R >>")));
        assert!(!is_field(&d("<< /Title (x) /Parent 3 0 R /Next 4 0 R >>")));
    }

    #[test]
    fn actions_are_read_whatever_their_type_but_roles_of_the_structure_are_not() {
        assert_eq!(action_type(&d("<< /S /Launch /F (a) >>")), Some("Launch"));
        assert_eq!(
            action_type(&d("<< /Type /Act /S /Launch >>")),
            Some("Launch")
        );
        assert_eq!(action_type(&d("<< /Type /StructElem /S /Link >>")), None);
        assert_eq!(action_type(&d("<< /S /JavaScript /Subtype /X >>")), None);
        assert_eq!(action_type(&d("<< /S /P >>")), None);
    }
}
