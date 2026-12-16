<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/cellstream-logo-dark.svg">
    <img src="assets/cellstream-logo-light.svg" alt="cellstream" width="420">
  </picture>
</h1>

[Italiano](README.it.md)

Streaming read and write of **csv, xls, xlsx and ods** spreadsheets, with low memory that does not grow with the size of the file. A Core in Rust and, next, a native PHP extension.

> **Status**: work in progress, not yet published. The Rust Core reads and writes all four formats; the PHP Binding is the next phase. The first release (0.x) comes after the PHP Binding, the analysis phase and the API review. Until then the API may change.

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

The PHP extension (PHP 8.3, 8.4 and 8.5, NTS and ZTS; Linux, macOS and Windows) is the next phase. Its API is already defined in [§7 of the spec](docs/spec/v1/07-api-php.md).

## Out of scope

Editing an existing file, charts and images, pivot tables, macros, a calculation engine, encrypted files (detected and rejected), xlsb, fods, xlsx Strict, rich text. The full list, with the reasons, is in the issues labelled [`futuro`](https://github.com/zen-sol/cellstream/issues?q=is%3Aissue+label%3Afuturo).

## Documentation and contributing

The design documents are in Italian: the [specification](docs/spec/v1.md), the [architecture decisions](docs/adr/), the [glossary](GLOSSARY.md) and the [contributing rules](CONTRIBUTING.md). Code, doc comments and commits are in English.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
