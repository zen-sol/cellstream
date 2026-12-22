# Changelog

All notable changes to this project are documented in this file.

## [0.1.1] - 2026-12-22

### Bug Fixes

- *(php)* The musl binaries load without libgcc_s, as in the php:*-alpine images on arm64 (#757 24.20a) (#789)

## [0.1.0] - 2026-12-22

Initial release.

- Streaming read and write of csv, xls (BIFF8), xlsx and ods, behind one API, with a Memory Budget instead of memory that grows with the file.
- Formulas with their cached result, translated between the dialects of Excel and OpenFormula; Styles and Number Formats; merged cells; column widths; document properties; several sheets per workbook.
- A Core in Rust (`cellstream` on crates.io) and a native PHP extension (`cellstream/cellstream`, installed with PIE).

See the [README](https://github.com/zen-sol/cellstream#readme) for installation, platforms, performance and the known limitations.
