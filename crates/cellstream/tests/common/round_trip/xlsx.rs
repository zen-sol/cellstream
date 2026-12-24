//! The calls of the Formulas of xlsx (§5.2).

use proptest::prelude::*;

use super::generate::{Piece, cased};

/// A call of the functions of xlsx (§5.2): known, future and unknown ones,
/// which keep the case they were written with, with up to three arguments.
pub(super) fn call(
    argument: BoxedStrategy<Piece>,
    separator: impl Strategy<Value = &'static str>,
) -> impl Strategy<Value = Piece> {
    // Each with the fewest and the most arguments it is generated with: a
    // known one takes only the numbers Excel opens (#113).
    let functions = prop_oneof![
        4 => cased(&[
            "SUM", "AVERAGE", "IF", "CONCAT", "ROUND", "MAX", "XLOOKUP", "TEXTJOIN",
        ])
        .prop_map(|(name, upper)| {
            let (least, most) = match upper.as_str() {
                "IF" => (2, 3),
                "ROUND" => (2, 2),
                "XLOOKUP" | "TEXTJOIN" => (3, 3),
                _ => (1, 3),
            };
            (name, upper, least, most)
        }),
        1 => cased(&["MYFUNC", "UDF.TOTAL"]).prop_map(|(text, _)| (text.clone(), text, 0, 3)),
    ];
    (
        functions,
        prop::collection::vec(argument, 3),
        0_usize..=3,
        separator,
    )
        .prop_map(
            |((name, upper, least, most), arguments, count, separator)| {
                let (written, canonical): (Vec<_>, Vec<_>) =
                    arguments.into_iter().take(count.clamp(least, most)).unzip();
                (
                    format!("{name}({})", written.join(separator)),
                    format!("{upper}({})", canonical.join(separator)),
                )
            },
        )
}
