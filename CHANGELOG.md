# Changelog

All notable changes to this project are documented in this file.

## [0.1.2] - 2026-12-23

### Bug Fixes

- *(xlsx)* A Workbook with LET or LAMBDA opens in current Excel (#790) (#792 10.1c)
- *(ods)* A boolean in a constant array is TRUE, not the call TRUE() (#615) (#792 10.1a)
- *(formula)* The intersection binds tighter than the union, as in Excel (#366) (#792 10.1b)
- *(ods)* A quoted name that is no name of Excel gives no Formula (#768) (#792 10.1d)
- *(xls)* A function with more or fewer arguments than it takes gives no Formula (#659) (#792 10.1f)

### Features

- *(formula)* An immediate call such as LAMBDA(x,x+1)(1) reads and writes in xlsx (#203) (#792 10.1e)
- *(formula)* An immediate call of what a name gives, such as f(1)(2), reads and writes in xlsx (#793) (#792 10.1h)

## [0.1.1] - 2026-12-22

### Bug Fixes

- *(php)* The musl binaries load without libgcc_s, as in the php:*-alpine images on arm64 (#757 24.20a) (#789)

## [0.1.0] - 2026-12-22

Initial release.

- Streaming read and write of csv, xls (BIFF8), xlsx and ods, behind one API, with a Memory Budget instead of memory that grows with the file.
- Formulas with their cached result, translated between the dialects of Excel and OpenFormula; Styles and Number Formats; merged cells; column widths; document properties; several sheets per workbook.
- A Core in Rust (`cellstream` on crates.io) and a native PHP extension (`cellstream/cellstream`, installed with PIE).

See the [README](https://github.com/zen-sol/cellstream#readme) for installation, platforms, performance and the known limitations.
