//! The calls of the Formulas of xlsx (§5.2).

use proptest::prelude::*;

use super::generate::{Piece, cased};

/// A call of the functions of xlsx (§5.2): known, future and unknown ones,
/// which keep the case they were written with, with up to three arguments.
pub(super) fn call(
    argument: BoxedStrategy<Piece>,
    separator: impl Strategy<Value = &'static str>,
) -> impl Strategy<Value = Piece> {
    let functions = prop_oneof![
        4 => cased(&[
            "SUM", "AVERAGE", "IF", "CONCAT", "ROUND", "MAX", "XLOOKUP", "TEXTJOIN",
        ]),
        1 => cased(&["MYFUNC", "UDF.TOTAL"]).prop_map(|(text, _)| (text.clone(), text)),
    ];
    (functions, prop::collection::vec(argument, 0..4), separator).prop_map(
        |((name, upper), arguments, separator)| {
            let (written, canonical): (Vec<_>, Vec<_>) = arguments.into_iter().unzip();
            (
                format!("{name}({})", written.join(separator)),
                format!("{upper}({})", canonical.join(separator)),
            )
        },
    )
}
