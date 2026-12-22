<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/zen-sol/cellstream/main/assets/cellstream-logo-dark.svg">
    <img src="https://raw.githubusercontent.com/zen-sol/cellstream/main/assets/cellstream-logo-light.svg" alt="cellstream" width="420">
  </picture>
</h1>

[Italiano](https://github.com/zen-sol/cellstream/blob/main/README.it.md)

Streaming read and write of **csv, xls, xlsx and ods** spreadsheets, with low memory that does not grow with the size of the file. A Core in Rust and a native PHP extension.

## Why cellstream

- **Streaming in both directions**: rows are read and written one at a time. No structure grows with the number of rows: what can grow with the file counts against a Memory Budget, and the shared strings spill to anonymous temporary files when they reach it.
- **Four formats, read and write**, behind one API:

  | Format | Read | Write |
  |---|---|---|
  | csv (RFC 4180 and the Excel dialect) | yes | yes |
  | xlsx (OOXML Transitional) | yes, xlsm too (macros ignored) | yes |
  | xls (BIFF8) | yes | **yes** |
  | ods (ODF 1.2–1.4) | yes | yes (ODF 1.4) |

- **xls writing** in streaming, for systems that still need the old format.
- **More than values**: Formulas with their cached result, translated between the dialects of Excel and OpenFormula; the common core of Styles and Number Formats; merged cells; column widths; standard document properties; several sheets per workbook.
- **Robust on hostile files**: no count declared by a file is trusted, a malformed input gives an error and never a panic, and the crate forbids `unsafe` code.
- **Clean-room**: written only from the public specifications (ECMA-376, ODF 1.4, [MS-XLS] and the related Microsoft documents), and checked against files saved by Excel desktop and LibreOffice.

## Performance

Measured from PHP 8.3, through the Binding, on mixed data (integers, decimals, strings, Bools and dates) in 20 columns. Every measure has its own process, and a read touches every Value.

**Time**, in seconds: the median of 5 runs on 100,000 rows (65,536 for xls).

| | cellstream | Compared with | |
|---|---:|---|---:|
| xlsx read | **2.58** | OpenSpout 11.79 | 4.6× faster |
| xlsx write | **2.58** | OpenSpout 10.64 | 4.1× faster |
| ods read | **4.86** | OpenSpout 5.80 | 1.2× faster |
| ods write | **2.07** | OpenSpout 11.13 | 5.4× faster |
| xls read | **0.64** | PhpSpreadsheet 9.63 | 15× faster |
| xls write | **0.91** | PhpSpreadsheet 24.86 | 27× faster |
| csv read | **0.31** | `fgetcsv` 0.74 | 2.4× faster |
| csv write | **1.27** | `fputcsv` 1.29 | 1.0× faster |

**Memory**, in MiB: the peak RSS of the process, net of an empty PHP script, on 1,000 rows and on 1,048,576 rows (65,536 for xls, the limit of the format).

| | cellstream, 1,000 rows | cellstream, all rows | Compared with, all rows |
|---|---:|---:|---|
| xlsx read | 2.7 | **6.8** | OpenSpout 3.7 |
| xlsx write | 3.0 | **5.7** | OpenSpout 1.9 |
| ods read | 2.4 | **2.4** | OpenSpout 1.7 |
| ods write | 2.7 | **2.7** | OpenSpout 1.8 |
| xls read | 1.9 | **6.0** | PhpSpreadsheet 838 |
| xls write | 2.3 | **5.3** | PhpSpreadsheet 800 |
| csv read | 1.9 | **1.9** | `fgetcsv` 0.4 |
| csv write | 1.9 | **2.0** | `fputcsv` 0.4 |

OpenSpout and the csv functions of PHP stream too, and use less memory. In xlsx and xls, files with many distinct strings take up to 4 MiB more to keep or deduplicate them, and the rest goes to a temporary file: that is most of the difference between the two columns of cellstream.

Figures of 20 December 2026, on one machine (Ubuntu 24.04 in WSL2, PHP 8.3.37), with cellstream before 0.1.0, OpenSpout 4.33.0 and PhpSpreadsheet 5.12.0. The [method](https://github.com/zen-sol/cellstream/blob/main/docs/spec/v1/11-obiettivi-misurabili.md) (in Italian), the [code](https://github.com/zen-sol/cellstream/tree/main/bench/) and the [raw results](https://github.com/zen-sol/cellstream/tree/main/bench/results/) are in the repository.

## Installation

cellstream is at 0.x: until 1.0 the API may change between two minor versions.

**Rust**, 1.100 or later:

```sh
cargo add cellstream
```

**PHP** 8.3, 8.4 and 8.5, NTS and ZTS, with [PIE](https://github.com/php/pie):

```sh
pie install cellstream/cellstream
```

PIE downloads a prebuilt binary for Linux x86_64 and aarch64 (glibc and musl), macOS arm64 and Windows x64, and enables the extension. On other systems it builds from source, which needs Rust 1.100 or later ([rustup](https://rustup.rs)), clang and the PHP development files (`phpize`); on Windows there is no build from source.

## Rust

```rust
use cellstream::{CellInput, ReadOptions, WriteOptions, create_path, open_path};

fn main() -> cellstream::Result<()> {
    // Read: the format comes from the content, one row at a time.
    let mut reader = open_path("input.xlsx", ReadOptions::default())?;
    reader.select_sheet(0)?;
    while let Some(row) = reader.next_row()? {
        for (column, cell) in row.cells() {
            println!("row {} column {column}: {:?}", row.index(), cell.value());
        }
    }

    // Write: the format comes from the extension.
    let mut writer = create_path("report.xls", WriteOptions::default())?;
    writer.start_sheet("Report", &[])?;
    writer.add_row(0, [(0, CellInput::new("Total")), (1, CellInput::new(6.0).with_formula("=SUM(B2:B4)"))], None)?;
    writer.finish()?;
    Ok(())
}
```

Rows and columns are 0-based. `finish()` is required: without it the output is discarded.

## PHP

The PHP extension installs with PIE (see [Installation](#installation)). Its API is described in [§7 of the spec](https://github.com/zen-sol/cellstream/blob/main/docs/spec/v1/07-api-php.md) (in Italian).

## Out of scope

Editing an existing file, charts and images, pivot tables, macros, a calculation engine, encrypted files (detected and rejected), xlsb, fods, xlsx Strict, rich text. The full list, with the reasons, is in the issues labelled [`futuro`](https://github.com/zen-sol/cellstream/issues?q=is%3Aissue+label%3Afuturo).

## Known limitations

Data that can be lost or misread today, one line per open issue of the [Fase 10](https://github.com/zen-sol/cellstream/milestone/3) milestone; each fix removes its line.

### csv

- [#583](https://github.com/zen-sol/cellstream/issues/583): the round-trip test can generate a first Cell starting with U+FEFF, which the csv Writer rightly rejects (tests only).

### xlsx

- [#74](https://github.com/zen-sol/cellstream/issues/74): an empty String is written as an Empty Cell, so it reads back as Empty.
- [#214](https://github.com/zen-sol/cellstream/issues/214): a theme color with a positive tint can differ from Excel's by 1 or 2 per channel.
- [#274](https://github.com/zen-sol/cellstream/issues/274): an encrypted xlsx whose Compound File has a FAT longer than the file gives `Corrupt` instead of `Encrypted`.
- [#307](https://github.com/zen-sol/cellstream/issues/307): theme colors other than `srgbClr` and `sysClr` are read as absent.
- [#308](https://github.com/zen-sol/cellstream/issues/308): a `<mergeCells>` before `<sheetData>` is ignored without an error.

### xls

- [#68](https://github.com/zen-sol/cellstream/issues/68): past 56 colors, the Writer picks the nearest palette color by RGB distance, not by a perceptual one.
- [#99](https://github.com/zen-sol/cellstream/issues/99): the spaces and line breaks of a Formula are dropped when it is written.
- [#220](https://github.com/zen-sol/cellstream/issues/220): phonetic data (`ExtRst`) split by a `Continue` are read like format runs, without a flag byte; not verified against Excel.
- [#222](https://github.com/zen-sol/cellstream/issues/222): colors are read from the 56-color palette, not the exact ones of `XFExt` and of the `Theme` record.
- [#233](https://github.com/zen-sol/cellstream/issues/233): the spaces and line breaks of a Formula saved by Excel are dropped when it is read.
- [#241](https://github.com/zen-sol/cellstream/issues/241): Analysis ToolPak functions saved by a non-English Excel keep their localized name (`DATA.MESE` for `EDATE`).
- [#273](https://github.com/zen-sol/cellstream/issues/273): Cells out of order, written by programs other than Excel, give `Corrupt`.
- [#289](https://github.com/zen-sol/cellstream/issues/289): Formulas in the BIFF4 Formula record (`0x0406`) are ignored, and their Cells read as Empty.
- [#309](https://github.com/zen-sol/cellstream/issues/309): a `MulRk` or `MulBlank` without its final `colLast` silently loses its last entry.
- [#659](https://github.com/zen-sol/cellstream/issues/659): a `PtgFuncVar` with an argument count outside the function's range is read as it is, and writing it back fails.
- [#709](https://github.com/zen-sol/cellstream/issues/709): the search for the `WsBool` of a dialog sheet also stops at `EOF` and at a nested `BOF`.

### ods

- [#350](https://github.com/zen-sol/cellstream/issues/350): Number Formats with no data style equivalent (`mmmmm`, `A/P`, eras, `[DBNum1]`, …) give `InvalidValue` when written.
- [#351](https://github.com/zen-sol/cellstream/issues/351): the `?` placeholder of a Number Format is written as `#`, and `_x` as a space.
- [#352](https://github.com/zen-sol/cellstream/issues/352): hair and dash-dot borders, and justified or distributed alignments, are approximated (`InvalidValue` with `Strict`).
- [#353](https://github.com/zen-sol/cellstream/issues/353): data styles with a quarter, a week of the year, an era or a boolean are read as `General`.
- [#354](https://github.com/zen-sol/cellstream/issues/354): `ORG.OPENOFFICE.*` and `ORG.LIBREOFFICE.*` functions stay as written, and give `InvalidValue` when written to xls.
- [#355](https://github.com/zen-sol/cellstream/issues/355): an Error Value constant saved by Excel (`of:=#N/A`) reads back as a Formula.
- [#356](https://github.com/zen-sol/cellstream/issues/356): Sheet names longer than 31 characters are written, though Excel accepts at most 31.
- [#366](https://github.com/zen-sol/cellstream/issues/366): a union and an intersection without parentheses (`[.A1]~[.B1]![.C1]`) are read with the opposite precedence.
- [#387](https://github.com/zen-sol/cellstream/issues/387): `msoxl:` Formulas, written by Excel 2007 SP2, give `formula()` None.
- [#393](https://github.com/zen-sol/cellstream/issues/393): Error Values written by a localized LibreOffice (`#NOME?`) are read as `Other`.
- [#405](https://github.com/zen-sol/cellstream/issues/405): a DateTime without a Number Format is shown by LibreOffice in US order; not verified against Excel.
- [#416](https://github.com/zen-sol/cellstream/issues/416): LibreOffice reads `thin` borders as hairlines, so converting to xlsx it loses dashed, dotted and double.
- [#433](https://github.com/zen-sol/cellstream/issues/433): Excel reads a negative Duration as `#VALUE!`.
- [#435](https://github.com/zen-sol/cellstream/issues/435): a Date with a Number Format that is not a date: Excel ignores the format and loses it when saving.
- [#457](https://github.com/zen-sol/cellstream/issues/457): the text of a `<text:list>` in a cell is dropped.
- [#531](https://github.com/zen-sol/cellstream/issues/531): a hidden column is written with width `0cm`, which the ODF schema does not allow (Excel does the same).
- [#615](https://github.com/zen-sol/cellstream/issues/615): booleans in a constant array are written as `TRUE()` and `FALSE()`, which are not constants.
- [#768](https://github.com/zen-sol/cellstream/issues/768): a quoted name after `$$` with a space (`$$'a b'`) is read as an intersection instead of None.

### All formats

- [#55](https://github.com/zen-sol/cellstream/issues/55): in Rust, a `StyleId` of another Writer silently gives the wrong Style.
- [#57](https://github.com/zen-sol/cellstream/issues/57): output to a path that replaces a file gets the permissions of a new file, not those of the replaced one.
- [#173](https://github.com/zen-sol/cellstream/issues/173): Formulas nested beyond 64 levels give `formula()` None.
- [#174](https://github.com/zen-sol/cellstream/issues/174): Formulas citing another Workbook give `formula()` None.
- [#176](https://github.com/zen-sol/cellstream/issues/176): array Formulas (CSE or dynamic) read as normal Formulas, without their kind and range.
- [#193](https://github.com/zen-sol/cellstream/issues/193): an accounting underline is read as `Single` or `Double`.
- [#203](https://github.com/zen-sol/cellstream/issues/203): a LAMBDA called at once (`LAMBDA(y,y+1)(1)`) gives `InvalidValue` when written and `formula()` None when read.
- [#306](https://github.com/zen-sol/cellstream/issues/306): in the 1900 Date System, serials of day 0 and day 60 stay Number even with a time and a date format.
- [#529](https://github.com/zen-sol/cellstream/issues/529): a LET or LAMBDA parameter named like a function (`=LET(sum,1,SUM(A1))`): the function wins; not verified against Excel.
- [#579](https://github.com/zen-sol/cellstream/issues/579): `xlpm.x` in the scope of the parameter `x` is rejected, and `_xlpm.x` used without the prefix reads as `=LET(x,1,x)`; not verified against Excel.
- [#601](https://github.com/zen-sol/cellstream/issues/601): Sheet names are compared through Unicode uppercase, so `Straße` and `STRASSE` collide; not verified against Excel.
- [#607](https://github.com/zen-sol/cellstream/issues/607): in xlsx and ods, a part whose UTF-8 name is only in the Info-ZIP Unicode Path extra field is not found.
- [#631](https://github.com/zen-sol/cellstream/issues/631): in `0;@` and `0;-0;@` the `@` section counts by position (negatives, zero); not verified against Excel.

## Documentation and contributing

The design documents are in Italian: the [specification](https://github.com/zen-sol/cellstream/blob/main/docs/spec/v1.md), the [architecture decisions](https://github.com/zen-sol/cellstream/tree/main/docs/adr/), the [glossary](https://github.com/zen-sol/cellstream/blob/main/GLOSSARY.md) and the [contributing rules](https://github.com/zen-sol/cellstream/blob/main/CONTRIBUTING.md). Code, doc comments and commits are in English.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/zen-sol/cellstream/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/zen-sol/cellstream/blob/main/LICENSE-MIT), at your option.
