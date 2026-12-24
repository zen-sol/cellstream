# Changelog

All notable changes to this project are documented in this file.

## [0.2.0] - 2026-12-24

### Features

- *(xls)* The spaces and line breaks of a Formula read from xls are kept, as Excel shows them (#233) (#792 10.8b)
- *(xls)* The spaces and line breaks of a Formula are written to xls, as Excel writes them (#99) (#792 10.8c)
- *(formula)* A Cell to write takes the kind and the range of an array Formula (#176) (#792 10.7b)
- *(formula)* The xlsx Writer writes array Formulas, a dynamic one with its metadata (#176) (#792 10.7d)
- *(formula)* The xls and ods Writers write array Formulas (#176) (#792 10.7e)
- *(formula)* The Readers give the kind and the range of an array Formula (#176) (#792 10.7c)
- *(formula)* No Formula, array or merged range shares a Cell with an array Formula (#176) (#792 10.7f)
- *(ods)* With Approximate, a Number Format ods cannot hold loses its language or colour, or becomes General (#350) (#792 10.5b)
- *(ods)* A date or time style that cannot be read stays one, never General, and add_style of xls and xlsx refuses a condition Excel cannot hold (#353) (#792 10.5c)
- *(xls)* Read the theme of the Theme record, the colours that XFExt names (#222) (#792 10.6a)
- *(xls)* Read the exact colours of XFExt, with the theme of the Theme record; a colour read from an xls can now be outside the palette (#222) (#792 10.6b)
- *(style)* Accounting underlines read and write as Underline::SingleAccounting and Underline::DoubleAccounting, in ods as single and double (#193) (#792 10.6c)

### Bug Fixes

- Sheet names are compared by the lowercase of each character, as in Excel (#601) (#792 10.4b)
- *(xlsx)* A <mergeCells> before <sheetData> gives its merged ranges too (#308) (#792 10.4c)
- On Unix a replaced file keeps its permission bits (#57) (#792 10.4a)
- *(xlsx)* An encrypted xlsx whose FAT is longer than the file gives Encrypted (#274) (#792 10.3c)
- *(xls)* Cells out of order or repeated, and column widths after the data, are read instead of giving Corrupt (#273) (#792 10.3d)
- *(ods)* A date or a Duration whose Number Format is of another type keeps that format in Excel (#435) (#792 10.2b)
- *(ods)* A negative Duration is written in days, which Excel reads instead of giving #VALUE! (#433) (#792 10.2c)
- *(ods)* Borders are written with widths that LibreOffice does not read as hairlines, and a hairline reads back as Hair (#416) (#792 10.2d)
- *(ods)* A hidden column is written without a width, since the ODF schema refuses 0cm (#531) (#792 10.2e)
- *(ods)* An Error Value constant saved by Excel reads back without a Formula (#355) (#792 10.2f)
- *(formula)* A Formula that xlsx or ods would write longer than 8,192 characters is refused with LimitExceeded, instead of giving a File Excel does not open (#807) (#792 10.10) (#814)
- *(ods)* In repeated rows and Cells each copy of an array Formula has its own range, and a copy inside the range of one before it gives its Value only, so what is read writes back (#176) (#792 10.9 R2)
- *(ods)* An Error Value in the range of an array Formula is written without a table:formula of its own (#176) (#792 10.9 R1)
- *(ods)* A Formula of 8,192 characters, which Excel drops from an ods, is refused (#792 10.9 R16)
- *(xls)* XFExt does not change the font colour of the Font of Normal, as in Excel (#792 10.9 R17)
- *(formula)* A Formula with parentheses nested on the right of its operators no longer takes its memory once for each level, in every Reader and Writer (#821) (#823)

### Performance

- *(reader)* The attributes of array Formulas and of the Metadata part are searched only in the Cells that can have them (#824)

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
