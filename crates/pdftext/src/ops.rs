//! The operators of content streams and the operands the specification gives them.

use crate::content::{Op, Operand};

/// The kind of an operand that an operator takes.
#[derive(Clone, Copy, PartialEq)]
enum K {
    /// A finite number.
    N,
    /// An integer in a range.
    I(i64, i64),
    Name,
    Str,
    /// An array of numbers.
    Nums,
    /// An array of strings and numbers.
    Text,
    /// A name or a dictionary.
    NameOrDict,
}

use K::*;

/// The operators of the specification and their operands. `sc`, `SC`, `scn` and `SCN` take a
/// variable number and are checked apart.
const OPERATORS: &[(&[u8], &[K])] = &[
    (b"b", &[]),
    (b"B", &[]),
    (b"b*", &[]),
    (b"B*", &[]),
    (b"BDC", &[Name, NameOrDict]),
    (b"BI", &[]),
    (b"BMC", &[Name]),
    (b"BT", &[]),
    (b"BX", &[]),
    (b"c", &[N, N, N, N, N, N]),
    (b"cm", &[N, N, N, N, N, N]),
    (b"CS", &[Name]),
    (b"cs", &[Name]),
    (b"d", &[Nums, N]),
    (b"d0", &[N, N]),
    (b"d1", &[N, N, N, N, N, N]),
    (b"Do", &[Name]),
    (b"DP", &[Name, NameOrDict]),
    (b"EMC", &[]),
    (b"ET", &[]),
    (b"EX", &[]),
    (b"f", &[]),
    (b"F", &[]),
    (b"f*", &[]),
    (b"G", &[N]),
    (b"g", &[N]),
    (b"gs", &[Name]),
    (b"h", &[]),
    (b"i", &[N]),
    (b"j", &[I(0, 2)]),
    (b"J", &[I(0, 2)]),
    (b"K", &[N, N, N, N]),
    (b"k", &[N, N, N, N]),
    (b"l", &[N, N]),
    (b"m", &[N, N]),
    (b"M", &[N]),
    (b"MP", &[Name]),
    (b"n", &[]),
    (b"q", &[]),
    (b"Q", &[]),
    (b"re", &[N, N, N, N]),
    (b"RG", &[N, N, N]),
    (b"rg", &[N, N, N]),
    (b"ri", &[Name]),
    (b"s", &[]),
    (b"S", &[]),
    (b"sh", &[Name]),
    (b"T*", &[]),
    (b"Tc", &[N]),
    (b"Td", &[N, N]),
    (b"TD", &[N, N]),
    (b"Tf", &[Name, N]),
    (b"Tj", &[Str]),
    (b"TJ", &[Text]),
    (b"TL", &[N]),
    (b"Tm", &[N, N, N, N, N, N]),
    (b"Tr", &[I(0, 7)]),
    (b"Ts", &[N]),
    (b"Tw", &[N]),
    (b"Tz", &[N]),
    (b"v", &[N, N, N, N]),
    (b"w", &[N]),
    (b"W", &[]),
    (b"W*", &[]),
    (b"y", &[N, N, N, N]),
    (b"'", &[Str]),
    (b"\"", &[N, N, Str]),
];

/// The operators that take a number of colour components.
const COLOUR_OPERATORS: [&[u8]; 4] = [b"sc", b"SC", b"scn", b"SCN"];

/// The most components of a colour (a DeviceN colour space has up to 32).
const MAX_COMPONENTS: usize = 32;

/// Whether the operator is one of the specification.
pub fn is_known(name: &[u8]) -> bool {
    OPERATORS.iter().any(|(n, _)| *n == name) || COLOUR_OPERATORS.contains(&name)
}

fn kind_name(k: K) -> &'static str {
    match k {
        N => "a number",
        I(..) => "an integer",
        Name => "a name",
        Str => "a string",
        Nums => "an array of numbers",
        Text => "an array of strings and numbers",
        NameOrDict => "a name or a dictionary",
    }
}

fn fits(k: K, a: &Operand) -> bool {
    match (k, a) {
        (N, Operand::Num(v)) => v.is_finite(),
        (I(lo, hi), Operand::Num(v)) => {
            v.is_finite() && v.fract() == 0.0 && *v >= lo as f64 && *v <= hi as f64
        }
        (Name, Operand::Name(_)) => true,
        (Str, Operand::Str(_)) => true,
        (Nums, Operand::Array(items)) => items
            .iter()
            .all(|x| matches!(x, Operand::Num(v) if v.is_finite())),
        (Text, Operand::Array(items)) => items
            .iter()
            .all(|x| matches!(x, Operand::Str(_)) || matches!(x, Operand::Num(v) if v.is_finite())),
        (NameOrDict, Operand::Name(_) | Operand::Dict(_)) => true,
        _ => false,
    }
}

/// Why the operands of a known operator are not the ones that the specification gives, or `None`
/// when they are (and for an operator that is not known: see [`is_known`]).
pub fn operand_problem(op: &Op) -> Option<String> {
    let name = String::from_utf8_lossy(op.name);
    if COLOUR_OPERATORS.contains(&op.name) {
        let (names, nums) = op.args.iter().fold((0, 0), |(a, b), x| match x {
            Operand::Name(_) => (a + 1, b),
            Operand::Num(v) if v.is_finite() => (a, b + 1),
            _ => (a + 1000, b),
        });
        let pattern_name_last = matches!(op.args.last(), Some(Operand::Name(_)));
        let with_name = op.name == b"scn" || op.name == b"SCN";
        let ok = names < 1000
            && nums <= MAX_COMPONENTS
            && if with_name {
                (names == 0 && nums >= 1) || (names == 1 && pattern_name_last)
            } else {
                names == 0 && nums >= 1
            };
        return (!ok).then(|| {
            format!(
                "the operator {name} has operands that are not a colour (1 to {MAX_COMPONENTS} numbers{})",
                if with_name { ", and a name last" } else { "" }
            )
        });
    }
    let (_, kinds) = OPERATORS.iter().find(|(n, _)| *n == op.name)?;
    if op.args.len() != kinds.len() {
        return Some(format!(
            "the operator {name} has {} operands, and the specification gives it {}",
            op.args.len(),
            kinds.len()
        ));
    }
    for (i, (k, a)) in kinds.iter().zip(&op.args).enumerate() {
        if !fits(*k, a) {
            return Some(format!(
                "operand {} of the operator {name} is not {}",
                i + 1,
                kind_name(*k)
            ));
        }
    }
    None
}

/// Whether a token is an operator of the content stream language.
pub fn is_operator(name: &[u8]) -> bool {
    matches!(
        name,
        b"b" | b"B"
            | b"b*"
            | b"B*"
            | b"BDC"
            | b"BI"
            | b"BMC"
            | b"BT"
            | b"BX"
            | b"c"
            | b"cm"
            | b"CS"
            | b"cs"
            | b"d"
            | b"d0"
            | b"d1"
            | b"Do"
            | b"DP"
            | b"EI"
            | b"EMC"
            | b"ET"
            | b"EX"
            | b"f"
            | b"F"
            | b"f*"
            | b"G"
            | b"g"
            | b"gs"
            | b"h"
            | b"i"
            | b"ID"
            | b"j"
            | b"J"
            | b"K"
            | b"k"
            | b"l"
            | b"m"
            | b"M"
            | b"MP"
            | b"n"
            | b"q"
            | b"Q"
            | b"re"
            | b"RG"
            | b"rg"
            | b"ri"
            | b"s"
            | b"S"
            | b"SC"
            | b"sc"
            | b"SCN"
            | b"scn"
            | b"sh"
            | b"T*"
            | b"Tc"
            | b"Td"
            | b"TD"
            | b"Tf"
            | b"Tj"
            | b"TJ"
            | b"TL"
            | b"Tm"
            | b"Tr"
            | b"Ts"
            | b"Tw"
            | b"Tz"
            | b"v"
            | b"w"
            | b"W"
            | b"W*"
            | b"y"
            | b"'"
            | b"\""
    )
}
