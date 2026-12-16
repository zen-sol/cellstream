<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cellstream-logo-dark.svg">
    <img src="assets/cellstream-logo-light.svg" alt="cellstream" width="420">
  </picture>
</h1>

[Italiano](README.it.md)

Streaming read and write of **csv, xls, xlsx and ods** spreadsheets, with low memory that does not grow with the size of the file. A Core in Rust and a native PHP extension.

> **Status**: work in progress, not yet published. The Rust Core and the PHP Binding read and write all four formats. The API review is in progress; the first release (0.x) comes after it and a second round of benchmarks and fuzzing. Until then the API may change.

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
| xlsx read | **2.55** | OpenSpout 11.65 | 4.6× faster |
| xlsx write | **2.90** | OpenSpout 10.49 | 3.6× faster |
| ods read | **4.33** | OpenSpout 5.77 | 1.3× faster |
| ods write | **2.23** | OpenSpout 10.99 | 4.9× faster |
| xls read | **0.65** | PhpSpreadsheet 9.87 | 15× faster |
| xls write | **1.08** | PhpSpreadsheet 24.62 | 23× faster |
| csv read | **0.30** | `fgetcsv` 0.74 | 2.5× faster |
| csv write | **1.23** | `fputcsv` 1.32 | 1.1× faster |

**Memory**, in MiB: the peak RSS of the process, net of an empty PHP script, on 1,000 rows and on 1,048,576 rows (65,536 for xls, the limit of the format).

| | cellstream, 1,000 rows | cellstream, all rows | Compared with, all rows |
|---|---:|---:|---|
| xlsx read | 2.7 | **6.7** | OpenSpout 3.7 |
| xlsx write | 3.2 | **5.9** | OpenSpout 1.8 |
| ods read | 2.6 | **2.4** | OpenSpout 1.6 |
| ods write | 2.7 | **2.7** | OpenSpout 1.5 |
| xls read | 2.0 | **8.0** | PhpSpreadsheet 838 |
| xls write | 2.7 | **5.7** | PhpSpreadsheet 798 |
| csv read | 1.8 | **1.6** | `fgetcsv` 0.4 |
| csv write | 1.7 | **1.8** | `fputcsv` 0.5 |

OpenSpout and the csv functions of PHP stream too, and use less memory. In xlsx and xls, files with many distinct strings take up to 4 MiB more to keep or deduplicate them, and the rest goes to a temporary file: that is most of the difference between the two columns of cellstream.

Indicative figures of December 2026, on one machine (Ubuntu 24.04 in WSL2), with a development version of cellstream, OpenSpout 4.33.0 and PhpSpreadsheet 5.12.0. They will be measured again before the first release. The [method](docs/spec/v1/11-obiettivi-misurabili.md) (in Italian), the [code](bench/) and the [raw results](bench/results/) are in the repository.

## Rust

Not yet on crates.io. Until then, as a git dependency (Rust 1.100 or later):

```toml
[dependencies]
cellstream = { git = "https://github.com/zen-sol/cellstream" }
```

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

The PHP extension works, but it has no packages to install yet. So far it is built and tested on Linux, with PHP 8.3 and 8.5; the first release targets PHP 8.3, 8.4 and 8.5, NTS and ZTS, on Linux, macOS and Windows. Its API is described in [§7 of the spec](docs/spec/v1/07-api-php.md) (in Italian).

## Out of scope

Editing an existing file, charts and images, pivot tables, macros, a calculation engine, encrypted files (detected and rejected), xlsb, fods, xlsx Strict, rich text. The full list, with the reasons, is in the issues labelled [`futuro`](https://github.com/zen-sol/cellstream/issues?q=is%3Aissue+label%3Afuturo).

## Documentation and contributing

The design documents are in Italian: the [specification](docs/spec/v1.md), the [architecture decisions](docs/adr/), the [glossary](GLOSSARY.md) and the [contributing rules](CONTRIBUTING.md). Code, doc comments and commits are in English.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
