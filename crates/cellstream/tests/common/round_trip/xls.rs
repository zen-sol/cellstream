//! What belongs to xls alone: the custom palette (§5.3), the Sheets it
//! reads back without quotes, the calls of BIFF8 and the areas as it reads
//! them back (§9.2).

use std::collections::BTreeSet;

use cellstream::{Color, Style};
use proptest::prelude::*;

use super::Workbook;
use super::generate::{Piece, with_case};

/// The custom palette of an xls (§5.3): the first 56 distinct colours, in
/// the order in which `write` registers the Styles and, in a Style, font,
/// fill, then the borders top, right, bottom, left and diagonal.
pub(super) struct Palette(Vec<Color>);

impl Palette {
    const SLOTS: usize = 56;

    pub(super) fn of(workbook: &Workbook) -> Self {
        let mut palette = Self(Vec::new());
        for sheet in &workbook.sheets {
            // `write` adds the Styles of the Cells, then those of the rows
            // that have Cells.
            for cell in sheet.cells.values() {
                if let Some(style) = &cell.style {
                    palette.add(style);
                }
            }
            let rows: BTreeSet<u32> = sheet.cells.keys().map(|&(row, _)| row).collect();
            for row in rows {
                if let Some(style) = sheet.row_styles.get(&row) {
                    palette.add(style);
                }
            }
        }
        palette
    }

    fn add(&mut self, style: &Style) {
        for color in colors(style) {
            if self.0.len() < Self::SLOTS && !self.0.contains(&color) {
                self.0.push(color);
            }
        }
    }

    /// `color` itself if it has a slot, else the nearest slot in RGB, the
    /// lowest of equals (§5.3).
    fn map(&self, color: Color) -> Color {
        if self.0.contains(&color) {
            return color;
        }
        let distance = |slot: &Color| {
            let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2);
            d(slot.r(), color.r()) + d(slot.g(), color.g()) + d(slot.b(), color.b())
        };
        // `min_by_key` keeps the first of equal keys: the lowest slot.
        self.0.iter().copied().min_by_key(distance).unwrap_or(color)
    }

    pub(super) fn apply(&self, style: &mut Style) {
        let map = |color: &mut Option<Color>| *color = color.map(|color| self.map(color));
        map(&mut style.font.color);
        map(&mut style.fill);
        for border in [
            &mut style.borders.top,
            &mut style.borders.right,
            &mut style.borders.bottom,
            &mut style.borders.left,
        ]
        .into_iter()
        .flatten()
        .chain(style.borders.diagonal.as_mut().map(|d| &mut d.border))
        {
            map(&mut border.color);
        }
    }
}

/// The colours of `style` in the order of the palette (§5.3).
fn colors(style: &Style) -> impl Iterator<Item = Color> {
    let borders = [
        style.borders.top,
        style.borders.right,
        style.borders.bottom,
        style.borders.left,
        style.borders.diagonal.map(|diagonal| diagonal.border),
    ];
    [style.font.color, style.fill]
        .into_iter()
        .chain(
            borders
                .into_iter()
                .map(|border| border.and_then(|b| b.color)),
        )
        .flatten()
}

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
