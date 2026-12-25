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
| xlsx read | **2.62** | OpenSpout 12.31 | 4.7× faster |
| xlsx write | **2.54** | OpenSpout 11.22 | 4.4× faster |
| ods read | **4.96** | OpenSpout 6.09 | 1.2× faster |
| ods write | **2.20** | OpenSpout 11.62 | 5.3× faster |
| xls read | **0.62** | PhpSpreadsheet 10.26 | 17× faster |
| xls write | **0.93** | PhpSpreadsheet 26.40 | 28× faster |
| csv read | **0.31** | `fgetcsv` 0.80 | 2.6× faster |
| csv write | **1.27** | `fputcsv` 1.44 | 1.1× faster |

**Memory**, in MiB: the peak RSS of the process, net of an empty PHP script, on 1,000 rows and on 1,048,576 rows (65,536 for xls, the limit of the format).

| | cellstream, 1,000 rows | cellstream, all rows | Compared with, all rows |
|---|---:|---:|---|
| xlsx read | 2.6 | **6.9** | OpenSpout 3.7 |
| xlsx write | 3.3 | **6.2** | OpenSpout 1.9 |
| ods read | 2.8 | **2.7** | OpenSpout 1.7 |
| ods write | 2.8 | **3.1** | OpenSpout 1.8 |
| xls read | 2.4 | **6.4** | PhpSpreadsheet 838 |
| xls write | 2.6 | **5.5** | PhpSpreadsheet 800 |
| csv read | 1.5 | **1.7** | `fgetcsv` 0.4 |
| csv write | 2.2 | **2.2** | `fputcsv` 0.4 |

OpenSpout and the csv functions of PHP stream too, and use less memory. In xlsx and xls, files with many distinct strings take up to 4 MiB more to keep or deduplicate them, and the rest goes to a temporary file: that is most of the difference between the two columns of cellstream.

xlsx and ods are compressed at level 5 of zlib; `WriteOptions::compression`, or `compression:` of `Writer::create` in PHP, takes any level from 1, the fastest, to 9, the smallest file.

Figures of 24 December 2026, on one machine (Ubuntu 24.04 in WSL2, PHP 8.3.37), with cellstream 0.2.0, OpenSpout 4.33.0 and PhpSpreadsheet 5.12.0; the memory of the other libraries is of 20 December, with the same versions. The [method](https://github.com/zen-sol/cellstream/blob/main/docs/spec/v1/11-obiettivi-misurabili.md) (in Italian), the [code](https://github.com/zen-sol/cellstream/tree/main/bench/) and the [raw results](https://github.com/zen-sol/cellstream/tree/main/bench/results/) are in the repository.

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

Use a `Writer` in the process that created it. After `pcntl_fork()`, a child that uses the `Writer` of its parent gets an `IoFailure`, at a later `addRow()` or at `close()`: create another `Writer` in the child. The parent goes on writing and closes its own.

## Out of scope

Editing an existing file, charts and images, pivot tables, macros, a calculation engine, encrypted files (detected and rejected), xlsb, fods, xlsx Strict, rich text. The full list, with the reasons, is in the issues labelled [`futuro`](https://github.com/zen-sol/cellstream/issues?q=is%3Aissue+label%3Afuturo).

## Known limitations

Data that can be lost or misread today, one line per open issue of the [Fase 10](https://github.com/zen-sol/cellstream/milestone/3) and [Fase 11](https://github.com/zen-sol/cellstream/milestone/4) milestones that loses data, plus the limits by design; each fix removes its line.

### xls

- [#812](https://github.com/zen-sol/cellstream/issues/812): the Writer does not write `XFExt`, so a color outside the 56-color palette, such as an exact one read from an xls, is approximated with `Approximate` and refused with `Strict`.

### All formats

- [#55](https://github.com/zen-sol/cellstream/issues/55): in Rust, a `StyleId` of another Writer silently gives the wrong Style.

### By design

- [#68](https://github.com/zen-sol/cellstream/issues/68): in xls, past 56 colors, the Writer picks the nearest palette color by RGB distance, not by a perceptual one.
- [#74](https://github.com/zen-sol/cellstream/issues/74): an empty String is written as an Empty Cell, so it reads back as Empty: Excel would keep it as a Cell that looks empty but for which `ISBLANK` is false.
- [#105](https://github.com/zen-sol/cellstream/issues/105): in xls, Analysis ToolPak functions (`EDATE`, `NETWORKDAYS`) give `InvalidValue` when written: an xls holds their name in the language of the Excel that saved it, so the File would suit only one language of Excel. In xlsx they are written.
- [#173](https://github.com/zen-sol/cellstream/issues/173): Formulas nested beyond 64 levels give `formula()` None.
- [#174](https://github.com/zen-sol/cellstream/issues/174): Formulas citing another Workbook give `formula()` None, and only their value is read: written back, Excel would recalculate them on opening and show `#REF!` instead of the value when the other file cannot be reached.
- [#214](https://github.com/zen-sol/cellstream/issues/214): in xlsx, a theme color with a positive tint can differ from Excel's by 1 or 2 per channel.
- [#220](https://github.com/zen-sol/cellstream/issues/220): in xls, phonetic data (`ExtRst`) split by a `Continue` are read like format runs, without a flag byte; not verified against Excel.
- [#289](https://github.com/zen-sol/cellstream/issues/289): in xls, Formulas in the BIFF4 Formula record (`0x0406`) are ignored, and their Cells read as Empty.
- [#306](https://github.com/zen-sol/cellstream/issues/306): in the 1900 Date System, serials of day 0 and day 60 stay Number even with a time and a date format.
- [#307](https://github.com/zen-sol/cellstream/issues/307): in xlsx, theme colors other than `srgbClr` and `sysClr` are read as absent.
- [#309](https://github.com/zen-sol/cellstream/issues/309): in xls, a `MulRk` or `MulBlank` without its final `colLast` silently loses its last entry.
- [#350](https://github.com/zen-sol/cellstream/issues/350), [#353](https://github.com/zen-sol/cellstream/issues/353): in ods, writing with `Approximate`, a Number Format with no data style equivalent loses its language or its color, or becomes `General`; reading, data styles with a quarter, a week of the year, an era or a boolean are not translated: a date becomes `m/d/yyyy`, the rest `General`.
- [#351](https://github.com/zen-sol/cellstream/issues/351): in ods, the `?` placeholder of a Number Format is written as `#`, and `_x` as a space.
- [#352](https://github.com/zen-sol/cellstream/issues/352): in ods, hair and dash-dot borders, and justified or distributed alignments, are approximated (`InvalidValue` with `Strict`).
- [#354](https://github.com/zen-sol/cellstream/issues/354): in ods, `ORG.OPENOFFICE.*` and `ORG.LIBREOFFICE.*` functions stay as written, and give `InvalidValue` when written to xls.
- [#356](https://github.com/zen-sol/cellstream/issues/356): in ods, Sheet names longer than 31 characters are written, though Excel accepts at most 31.
- [#387](https://github.com/zen-sol/cellstream/issues/387): in ods, `msoxl:` Formulas, written by Excel 2007 SP2, give `formula()` None.
- [#457](https://github.com/zen-sol/cellstream/issues/457): in ods, the text of a `<text:list>` in a cell is dropped.
- In ods, Excel opens a Date or DateTime before 1899-12-31 as `#N/A`, and shows 1899-12-31 as `00/01/1900`, though LibreOffice reads them: Excel has no dates before 1900.
- [#601](https://github.com/zen-sol/cellstream/issues/601): Sheet names are compared by the lowercase of each character, as in Excel except for rare letters: two names that differ only in the case of a Cherokee, Georgian or phonetic letter collide, though Excel accepts both; `Ε` and `ϵ`, and `Ι` and the iota U+1FBE, are accepted together, though Excel takes them for the same name.
- [#607](https://github.com/zen-sol/cellstream/issues/607): in xlsx and ods, a part whose UTF-8 name is only in the Info-ZIP Unicode Path extra field is not found.

## Documentation and contributing

The design documents are in Italian: the [specification](https://github.com/zen-sol/cellstream/blob/main/docs/spec/v1.md), the [architecture decisions](https://github.com/zen-sol/cellstream/tree/main/docs/adr/), the [glossary](https://github.com/zen-sol/cellstream/blob/main/GLOSSARY.md) and the [contributing rules](https://github.com/zen-sol/cellstream/blob/main/CONTRIBUTING.md). Code, doc comments and commits are in English.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/zen-sol/cellstream/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/zen-sol/cellstream/blob/main/LICENSE-MIT), at your option.
