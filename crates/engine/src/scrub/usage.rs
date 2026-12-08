//! What the content of a page, a form, a tiling pattern or a Type 3 font uses of its resources,
//! by the names its operators give: when pages are made flat, every other owner of resources keeps
//! only what its own content uses, so that what only a flat page drew (a font, an image, a form)
//! goes from the file even when the pages shared one dictionary of resources.

use std::collections::{HashMap, HashSet};

use partridge_pdftext::content::{for_each_op, Operand};
use partridge_pdftext::pdfobj::Obj;

/// The kinds of resources that content names, and that are cut to what it names.
pub const KINDS: [&str; 7] = [
    "Font",
    "XObject",
    "ExtGState",
    "ColorSpace",
    "Pattern",
    "Shading",
    "Properties",
];

/// The names content uses, by kind of resource.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Use(HashMap<&'static str, HashSet<Vec<u8>>>);

impl Use {
    fn add(&mut self, kind: &'static str, name: &[u8]) {
        self.0.entry(kind).or_default().insert(name.to_vec());
    }

    /// Adds every name `other` uses.
    pub fn add_all(&mut self, other: &Use) {
        for (kind, names) in &other.0 {
            self.0
                .entry(kind)
                .or_default()
                .extend(names.iter().cloned());
        }
    }

    /// Whether content uses the resource `name` of `kind`.
    pub fn uses(&self, kind: &str, name: &[u8]) -> bool {
        self.0.get(kind).is_some_and(|s| s.contains(name))
    }

    /// Adds what `data` (content) uses. `None` when the content cannot be read for sure: an
    /// operand a strict reader refuses, or an inline image whose end is in doubt. What the content
    /// uses is then not known, and nothing may be cut.
    pub fn read(&mut self, data: &[u8]) -> Option<()> {
        let mut ok = true;
        for_each_op(data, &mut |op| {
            if op.bad || op.inline_unsure {
                ok = false;
                return;
            }
            let name_at = |i: usize| match op.args.get(i) {
                Some(Operand::Name(n)) => Some(n.as_slice()),
                _ => None,
            };
            let last_name = || match op.args.last() {
                Some(Operand::Name(n)) => Some(n.as_slice()),
                _ => None,
            };
            match op.name {
                b"Tf" => name_at(0).map(|n| self.add("Font", n)),
                b"Do" => name_at(0).map(|n| self.add("XObject", n)),
                b"gs" => name_at(0).map(|n| self.add("ExtGState", n)),
                b"cs" | b"CS" => name_at(0).map(|n| self.add("ColorSpace", n)),
                b"scn" | b"SCN" => last_name().map(|n| self.add("Pattern", n)),
                b"sh" => name_at(0).map(|n| self.add("Shading", n)),
                b"BDC" | b"DP" => name_at(1).map(|n| self.add("Properties", n)),
                b"BI" => {
                    // Every name of the image's dictionary may be a colour space of the
                    // resources (`/CS /Cs1`): kept, whatever else it is.
                    if let Some((dict, _)) = op.inline {
                        for n in names(dict) {
                            self.add("ColorSpace", &n);
                        }
                    }
                    None
                }
                _ => None,
            };
        });
        ok.then_some(())
    }
}

/// The names written in a piece of content (the dictionary of an inline image), `#xx` undone.
fn names(text: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'/' {
            let start = i + 1;
            i += 1;
            while i < text.len()
                && !text[i].is_ascii_whitespace()
                && !b"/[]<>(){}%".contains(&text[i])
            {
                i += 1;
            }
            let raw = &text[start..i];
            let mut n = Vec::with_capacity(raw.len());
            let mut j = 0;
            while j < raw.len() {
                if raw[j] == b'#' && j + 2 < raw.len() + 1 {
                    if let Some(v) = raw
                        .get(j + 1..j + 3)
                        .and_then(|h| std::str::from_utf8(h).ok())
                        .and_then(|h| u8::from_str_radix(h, 16).ok())
                    {
                        n.push(v);
                        j += 3;
                        continue;
                    }
                }
                n.push(raw[j]);
                j += 1;
            }
            out.push(n);
        } else {
            i += 1;
        }
    }
    out
}

/// The bytes of a name of this crate's objects (each char one byte).
pub fn name_bytes(n: &str) -> Vec<u8> {
    n.chars().map(|c| c as u32 as u8).collect()
}

/// A dictionary of resources cut to what `used` names: in each kind of [`KINDS`], only the
/// entries the content uses (a kind with none left goes); every other key stays as it is.
/// `resolve` reads a reference.
pub fn prune(resources: &Obj, used: &Use, resolve: &dyn Fn(&Obj) -> Obj) -> Obj {
    let Obj::Dict(entries) = resolve(resources) else {
        return Obj::Dict(Vec::new());
    };
    let mut out = Vec::new();
    for (k, v) in entries {
        match KINDS.iter().find(|kind| **kind == k.as_str()) {
            Some(kind) => {
                let Obj::Dict(sub) = resolve(&v) else {
                    continue;
                };
                let kept: Vec<(String, Obj)> = sub
                    .into_iter()
                    .filter(|(n, _)| used.uses(kind, &name_bytes(n)))
                    .collect();
                if !kept.is_empty() {
                    out.push((k, Obj::Dict(kept)));
                }
            }
            None => out.push((k, v)),
        }
    }
    Obj::Dict(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_names_its_resources_by_kind() {
        let mut u = Use::default();
        u.read(b"q /GS1 gs /Cs1 cs /P1 scn /F2 12 Tf /Im0 Do /Sh1 sh /OC /MC0 BDC EMC BI /W 1 /H 1 /CS /Cs2 /BPC 8 ID \x00 EI Q")
            .unwrap();
        for (kind, name) in [
            ("ExtGState", "GS1"),
            ("ColorSpace", "Cs1"),
            ("Pattern", "P1"),
            ("Font", "F2"),
            ("XObject", "Im0"),
            ("Shading", "Sh1"),
            ("Properties", "MC0"),
            ("ColorSpace", "Cs2"),
        ] {
            assert!(u.uses(kind, name.as_bytes()), "{kind} {name}");
        }
        assert!(!u.uses("Font", b"F1"));
        // Content that cannot be read for sure: nothing is known.
        assert_eq!(Use::default().read(b"BT /F1 1+2 Tf ET"), None);
    }

    #[test]
    fn resources_keep_what_content_uses_and_every_other_key() {
        let mut u = Use::default();
        u.read(b"/F1 12 Tf").unwrap();
        let res = Obj::Dict(vec![
            (
                "Font".into(),
                Obj::Dict(vec![("F1".into(), Obj::Ref(5)), ("F2".into(), Obj::Ref(6))]),
            ),
            (
                "XObject".into(),
                Obj::Dict(vec![("Im0".into(), Obj::Ref(7))]),
            ),
            ("ProcSet".into(), Obj::Array(vec![Obj::Name("PDF".into())])),
        ]);
        let out = prune(&res, &u, &|x| x.clone());
        assert_eq!(
            out,
            Obj::Dict(vec![
                ("Font".into(), Obj::Dict(vec![("F1".into(), Obj::Ref(5))])),
                ("ProcSet".into(), Obj::Array(vec![Obj::Name("PDF".into())])),
            ])
        );
    }
}
