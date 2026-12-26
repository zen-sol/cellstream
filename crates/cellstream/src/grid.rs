//! The grid of xlsx and ods: 1,048,576 rows by 16,384 columns (spec §9.0,
//! [ECMA-376-1] §18.17.5.1). The grid of xls is in `xls::sheet`.

/// The last 0-based row of the grid.
pub(crate) const MAX_ROW: u32 = 1_048_575;
/// The last 0-based column of the grid.
pub(crate) const MAX_COLUMN: u16 = 16_383;
/// The error of a present Cell past the grid (spec §9.0).
pub(crate) const PAST_THE_GRID: &str =
    "a Cell is past the grid of 1,048,576 rows by 16,384 columns";

/// The grid of a File Format, for the merged ranges and the column widths.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Grid {
    /// The last 0-based row.
    pub(crate) last_row: u32,
    /// The last 0-based column.
    pub(crate) last_column: u16,
    /// How the error messages name the grid, such as "the grid of 65,536
    /// rows by 256 columns".
    pub(crate) name: &'static str,
}

/// The grid of xlsx and ods.
pub(crate) const GRID: Grid = Grid {
    last_row: MAX_ROW,
    last_column: MAX_COLUMN,
    name: "the grid of 1,048,576 rows by 16,384 columns",
};
