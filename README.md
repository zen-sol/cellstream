<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/zen-sol/cellstream/main/assets/cellstream-logo-dark.svg">
    <img src="https://raw.githubusercontent.com/zen-sol/cellstream/main/assets/cellstream-logo-light.svg" alt="cellstream" width="420">
  </picture>
</h1>

**Read and write Excel files of any size, in a few MB of memory.**

[Quick start](#quick-start) · [Recipes](https://github.com/zen-sol/cellstream/blob/main/docs/recipes.md) · [Installation](#installation) · [Performance](https://github.com/zen-sol/cellstream/blob/main/docs/performance.md) · [Known limitations](https://github.com/zen-sol/cellstream/blob/main/docs/limitations.md) · [Changelog](https://github.com/zen-sol/cellstream/blob/main/CHANGELOG.md)

cellstream reads and writes **xlsx, xls, ods and csv** one row at a time, and changes an existing one. It is a native **PHP** extension and a **Rust** crate, with the same engine in both.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/zen-sol/cellstream/main/assets/benchmark-dark.svg">
  <img src="https://raw.githubusercontent.com/zen-sol/cellstream/main/assets/benchmark-light.svg" alt="Bar charts of time and memory on 100,000 rows: cellstream is 1.8 to 43 times faster than OpenSpout and PhpSpreadsheet, and takes less than 8 MB" width="800">
</picture>

- **Fast**: 6 to 7 times faster than OpenSpout on xlsx, 21 to 27 times faster than PhpSpreadsheet on xls.
- **Small**: a million rows of xlsx in less than 8 MB.
- **Four formats, one API**: xls too, in both directions, for the systems that still ask for it.
- **More than values**: formulas with their results, styles, rich text, number formats, dates, merged cells, column widths and document properties, custom ones too.
- **Safe with files you do not trust**: a broken file gives an exception that says where, never a crash; in xlsx, xls and ods a string stays text, even one that starts with `=`.
- **Checked against the real thing**: the rules are tried in Excel and LibreOffice, and about 1,900 files of other projects are read again at each change.

## Quick start

```php
use CellStream\{Cell, Font, Reader, Style, Writer};

$bold = new Style(font: new Font(bold: true));
$money = new Style(numberFormat: '#,##0.00');

$writer = Writer::create('orders.xlsx'); // or .xls, .ods, .csv
$sheet = $writer->addSheet('Orders', columnWidths: [0 => 24]);
$sheet->addRow(['Customer', 'Date', 'Total'], $bold);
$sheet->addRow(['Ada', new DateTimeImmutable('2026-12-25'), new Cell(1280.5, style: $money)]);
$sheet->addRow(['Grace', new DateTimeImmutable('2026-12-26'), new Cell(640, style: $money)]);
$sheet->addRow(['Total', null, new Cell(1920.5, formula: '=SUM(C2:C3)', style: $money)]);
$writer->close(); // required: it completes the file

$reader = Reader::open('orders.xlsx'); // the format comes from the content
foreach ($reader->firstSheet()->rows() as $number => $row) {
    // 2 => ['Ada', DateTimeImmutable, 1280.5]
}
$reader->close();
```

The [recipes](https://github.com/zen-sol/cellstream/blob/main/docs/recipes.md) show the common jobs: a database export, a download, an import with its errors, a filled template, rows added to a log, a new sheet in a workbook, a formatted report, a European csv, and how to come from PhpSpreadsheet or OpenSpout. The whole API, with every option and exception, is in the [stub](https://github.com/zen-sol/cellstream/blob/main/crates/cellstream-php/cellstream.stub.php), which your editor can read.

Use a `Writer` in the process that created it. After `pcntl_fork()`, a child that uses the `Writer` of its parent gets an `IoFailure`: create another one in the child. The parent goes on writing and closes its own.

## Convert a file

One call, one row at a time, in constant memory:

```php
use function CellStream\convert;

$report = convert('report.xls', 'report.xlsx');
foreach ($report->losses as $losses) {
    echo "{$losses->reason->name}: {$losses->count}\n"; // what the new file cannot hold
}
foreach ($report->unreadContents as [$kind, $count]) {
    echo "not copied: $count {$kind->name}\n";
}
```

> **A conversion always loses images, charts, comments, macros, pivot tables, data validations, conditional formats, tables and defined names**, because cellstream does not read them. It copies values, rich text, formulas, styles, number formats, column widths, merged cells, frozen panes, page orientation, which sheet is active and document properties.

## Change a file

`Editor` opens an existing xlsx, ods, xls or csv, takes the changes (cells, styles, sheets, column widths, merged cells, document properties) and saves it, copying everything else as it is. Memory does not grow with the file.

```php
use CellStream\Editor;

$editor = Editor::open('orders.xlsx');
$editor->setCell('A2', 'Ada Lovelace'); // the cell keeps its style
$editor->appendRow(['Linus', new DateTimeImmutable('2026-12-27'), 99.5]);
$editor->save(); // or save('copy.xlsx')
```

After a change of values or formulas the formulas of the file have **no result until Excel or LibreOffice calculates them again**: see the [limits of editing](https://github.com/zen-sol/cellstream/blob/main/docs/limitations.md#editing-with-editor), pivot tables and tables included. An xls keeps the old results until a program computes them. In a csv, which you declare (`format: Format::Csv`), only the changed fields are written again, and every other byte stays.

## Installation

**PHP** 8.3, 8.4 and 8.5, with [PIE](https://github.com/php/pie):

```sh
pie install cellstream/cellstream
```

PIE downloads a ready binary, NTS or ZTS, for Linux x86_64 and aarch64 (glibc and musl), macOS arm64 and Windows x64, and enables the extension. Elsewhere it builds from source, which needs Rust 1.100 or later ([rustup](https://rustup.rs)), clang and `phpize`; on Windows there is no build from source.

For PHPStan and other tools that run without the extension, the [stubs](https://packagist.org/packages/cellstream/stubs) are a Composer package:

```sh
composer require --dev cellstream/stubs
```

**Rust** 1.100 or later:

```sh
cargo add cellstream
```

cellstream is at 0.x: until 1.0 the API may change between two minor versions.

## Is it for you?

| | cellstream | [OpenSpout](https://github.com/openspout/openspout) | [PhpSpreadsheet](https://github.com/PHPOffice/PhpSpreadsheet) |
|---|---|---|---|
| Reads and writes | xlsx, xls, ods, csv | xlsx, ods, csv | xlsx, xls, ods, csv and more |
| Memory | does not grow with the rows | does not grow with the rows | grows with the cells |
| Installs with | PIE, as an extension | Composer | Composer |
| Changes an existing file | xlsx, xls, ods, csv; no rows or columns inserted yet | no | yes |
| Charts | no | no | yes |
| Calculates formulas | no, it keeps the results you give | no | yes |

Choose cellstream for exports and imports that are large, frequent, or in xls. Choose PhpSpreadsheet to insert rows in an existing file, draw charts or calculate, and either of the two where you cannot install an extension.

Today cellstream does not read xlsb and fods, and leaves out images, charts, comments, macros and pivot tables; `unreadContents()` counts what a file holds and is not read. What can be lost or read differently from Excel is listed, case by case, in [Known limitations](https://github.com/zen-sol/cellstream/blob/main/docs/limitations.md).

## Rust

```rust
use cellstream::{CellInput, ReadOptions, WriteOptions, create_path, open_path};

fn main() -> cellstream::Result<()> {
    let mut writer = create_path("report.xlsx", WriteOptions::default())?;
    writer.start_sheet("Report", &[])?;
    writer.add_row(0, [(0, CellInput::new("Total")), (1, CellInput::new(6.0))], None)?;
    writer.finish()?; // required: without it the output is discarded

    let mut reader = open_path("report.xlsx", ReadOptions::default())?;
    reader.select_sheet(0)?;
    while let Some(row) = reader.next_row()? {
        for (column, cell) in row.cells() {
            println!("row {} column {column}: {:?}", row.index(), cell.value());
        }
    }
    Ok(())
}
```

Convert a file to another format, and see what the new one cannot hold:

```rust
use cellstream::{ConvertOptions, convert_path};

fn main() -> cellstream::Result<()> {
    let report = convert_path("report.xls", "report.xlsx", ConvertOptions::default())?;
    for losses in report.losses() {
        println!("{:?}: {}, first {:?}", losses.reason(), losses.count(), losses.first());
    }
    for (kind, count) in report.unread_contents() {
        println!("not read, so not copied: {count} {kind:?}");
    }
    Ok(())
}
```

Change an existing xlsx:

```rust
use cellstream::{CellInput, EditOptions, SaveOptions, edit_path};

fn main() -> cellstream::Result<()> {
    let mut editor = edit_path("report.xlsx", EditOptions::default())?;
    editor.set_cell(0, 1, CellInput::new(7.0))?; // B1
    editor.append_row([(0, CellInput::new("Extra")), (1, CellInput::new(1.0))])?;
    editor.save_path("report.xlsx", SaveOptions::default())?; // the same file, or another
    Ok(())
}
```

Rows and columns start at 0. The API is on [docs.rs](https://docs.rs/cellstream).

## Contributing

Bug reports are welcome, best with a file that shows the problem. cellstream is written only from the public specifications of the formats: please do not send code taken from other spreadsheet libraries.

Code and comments are in English; the design documents are in Italian: [specification](https://github.com/zen-sol/cellstream/blob/main/docs/spec/v1.md), [decisions](https://github.com/zen-sol/cellstream/tree/main/docs/adr/), [glossary](https://github.com/zen-sol/cellstream/blob/main/GLOSSARY.md) and [contributing rules](https://github.com/zen-sol/cellstream/blob/main/CONTRIBUTING.md).

## License

[Apache License 2.0](https://github.com/zen-sol/cellstream/blob/main/LICENSE-APACHE) or [MIT](https://github.com/zen-sol/cellstream/blob/main/LICENSE-MIT), at your option.
