//! The grid of xlsx and ods: 1,048,576 rows by 16,384 columns (spec §9.0,
//! [ECMA-376-1] §18.17.5.1). The grid of xls is in `xls::sheet`.

/// The last 0-based row of the grid.
pub(crate) const MAX_ROW: u32 = 1_048_575;
/// The last 0-based column of the grid.
pub(crate) const MAX_COLUMN: u16 = 16_383;
