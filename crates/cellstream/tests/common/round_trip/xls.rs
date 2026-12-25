//! What belongs to xls alone: the Sheets it reads back without quotes, the
//! calls of BIFF8 and the areas as it reads them back (§9.2).

use proptest::prelude::*;

use super::generate::{Piece, with_case};

/// The names of the generator's Sheets that xls reads back without quotes:
/// those the parser reads bare (§9.2, decision of 4.31), `2024` too.
pub(super) const BARE: [&str; 4] = ["Sheet1", "Data", "x", "2024"];

/// A call of a function of BIFF8 with as many arguments as it takes
/// (§9.2).
pub(super) fn call(
    argument: BoxedStrategy<Piece>,
    separator: impl Strategy<Value = &'static str>,
) -> impl Strategy<Value = Piece> {
    let functions = prop::sample::select(vec![
        ("SUM", 1, 3),
        ("AVERAGE", 1, 3),
        ("IF", 2, 3),
        ("ROUND", 2, 2),
        ("MAX", 1, 3),
        ("ABS", 1, 1),
        ("LEN", 1, 1),
        ("CONCATENATE", 1, 3),
        ("NOW", 0, 0),
    ]);
    let case = any::<u64>();
    (
        functions,
        case,
        prop::collection::vec(argument, 3),
        0_usize..=3,
        separator,
    )
        .prop_map(|((name, least, most), case, arguments, count, separator)| {
            let (written, canonical): (Vec<_>, Vec<_>) =
                arguments.into_iter().take(count.clamp(least, most)).unzip();
            (
                format!("{}({})", with_case(name, case), written.join(separator)),
                format!("{name}({})", canonical.join(separator)),
            )
        })
}

/// The text xls reads back for the area from column `c1` to `c2` and from
/// row `r1` to `r2`, each with its `$` (§9.2): all the rows are whole
/// columns, all the columns whole rows, and both whole rows, unless the `$`
/// of the two columns differ, then whole columns (`=A:$IV`, user decision
/// 9.5).
pub(super) fn area(
    c1: (&str, &str),
    c2: (&str, &str),
    r1: (&str, &str),
    r2: (&str, &str),
) -> String {
    let (all_rows, all_columns) = (r1.0 == "1" && r2.0 == "65536", c1.0 == "A" && c2.0 == "IV");
    let columns = format!("{}{}:{}{}", c1.1, c1.0, c2.1, c2.0);
    let rows = format!("{}{}:{}{}", r1.1, r1.0, r2.1, r2.0);
    match (all_rows, all_columns) {
        (true, false) => columns,
        (true, true) if c1.1 != c2.1 => columns,
        (_, true) => rows,
        (false, false) => format!(
            "{}{}{}{}:{}{}{}{}",
            c1.1, c1.0, r1.1, r1.0, c2.1, c2.0, r2.1, r2.0
        ),
    }
}

/// `a` and `b` from the lower `key` to the higher.
pub(super) fn ordered<T, U>(a: (T, U), b: (T, U), key: impl Fn(T) -> u32) -> ((T, U), (T, U))
where
    T: Copy,
{
    if key(b.0) < key(a.0) { (b, a) } else { (a, b) }
}

/// The index of a column written in letters, from 1.
pub(super) fn column_index(column: &str) -> u32 {
    column
        .bytes()
        .fold(0, |index, letter| index * 26 + u32::from(letter - b'A') + 1)
}

pub(super) fn row_index(row: &str) -> u32 {
    row.parse().unwrap_or(0)
}
