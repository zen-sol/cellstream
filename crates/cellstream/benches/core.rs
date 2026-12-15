//! §11 from Rust: the Core alone writes and reads the datasets of `bench/`,
//! with the same rows as the PHP runner, so the cost of the Binding is the
//! difference with the time measured from PHP. M (100K rows × 20) for csv,
//! xlsx and ods, L truncated to 65,536 rows for xls, each also with the
//! Styles except csv; the file is on disk, as in PHP. `cargo bench -- --test`
//! runs each once.

#[path = "common/rows.rs"]
mod rows;

use cellstream::{
    CellInput, Color, DateTime, Format, ReadOptions, Style, StyleId, Value, WriteOptions,
};
use criterion::{Criterion, criterion_group, criterion_main};
use rows::{Generated, Rows, Shape};
use std::hint::black_box;
use std::path::Path;

const COLUMNS: usize = 20;

/// The value of a bench step, or the end of the process: the lints forbid a
/// panic outside the tests.
fn ok<T, E: std::fmt::Display>(result: Result<T, E>) -> T {
    result.unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(1)
    })
}

/// The Value written for a generated one, as the Binding does: integers and
/// floats are numbers, a date is a `DateTime` at midnight.
fn value(generated: &Generated) -> Value<'_> {
    match generated {
        // Within ±1,000,000, so never 0 by default; the Binding would reject
        // an integer past ±2^53, not write 0.
        Generated::Integer(n) => Value::Number(f64::from(i32::try_from(*n).unwrap_or_default())),
        Generated::Float(x) => Value::Number(*x),
        Generated::String(s) => Value::String(s),
        Generated::Bool(b) => Value::Bool(*b),
        Generated::Date(d) => DateTime::new(*d, 0, 0, 0, 0).map_or(Value::Empty, Value::DateTime),
    }
}

/// Writes the dataset with seed 1, building first the Styles of the indexes,
/// whose bits are bold, the fill FFFF00 and the Number Format 0.00; 0 is none.
fn write(path: &Path, rows: usize, styled: bool) {
    let mut writer = ok(cellstream::create_path(path, WriteOptions::default()));
    let mut ids: Vec<Option<StyleId>> = vec![None];
    if styled {
        for index in 1..8 {
            let mut style = Style::default();
            style.font.bold = (index & 1 != 0).then_some(true);
            style.fill = (index & 2 != 0).then_some(Color::rgb(0xFF, 0xFF, 0));
            style.number_format = (index & 4 != 0).then(|| "0.00".to_owned());
            ids.push(Some(ok(writer.add_style(style))));
        }
    }
    ok(writer.start_sheet("Sheet1", &[]));
    for (row, (values, indexes)) in (0..).zip(Rows::new(
        1,
        rows,
        COLUMNS,
        Shape {
            styled,
            ..Shape::default()
        },
    )) {
        let cells = (0..).zip(&values).map(|(column, generated)| {
            let mut cell = CellInput::new(value(generated));
            cell.style = indexes
                .get(usize::from(column))
                .and_then(|&i| ids[usize::from(i)]);
            (column, cell)
        });
        ok(writer.add_row(row, cells, None));
    }
    ok(writer.finish());
}

/// Reads every row, touching each Value; the count of the Values must be
/// the count of the Cells of the dataset.
fn read(path: &Path, rows: usize) {
    // csv is not sniffed: the File Format is declared, from the extension.
    let options = Format::from_path(path).map_or_else(ReadOptions::default, |format| {
        ReadOptions::default().format(format)
    });
    let mut reader = ok(cellstream::open_path(path, options));
    ok(reader.select_sheet(0));
    let mut count = 0;
    while let Some(row) = ok(reader.next_row()) {
        for (_, cell) in row.cells() {
            if black_box(cell.value()) != Value::Empty {
                count += 1;
            }
        }
    }
    if count != rows * COLUMNS {
        eprintln!("{}: {count} Values, not {}", path.display(), rows * COLUMNS);
        std::process::exit(1);
    }
}

fn core(c: &mut Criterion) {
    let dir = ok(tempfile::tempdir());
    let datasets = [
        ("csv", "M", 100_000, false),
        ("xlsx", "M", 100_000, false),
        ("ods", "M", 100_000, false),
        ("xls", "L", 65_536, false),
        ("xlsx", "styled-M", 100_000, true),
        ("ods", "styled-M", 100_000, true),
        ("xls", "styled-L", 65_536, true),
    ];
    let mut group = c.benchmark_group("core");
    group.sample_size(10);
    for (extension, name, rows, styled) in datasets {
        // The writer and the reader take the File Format from the extension.
        let path = dir.path().join(format!("{name}.{extension}"));
        group.bench_function(format!("write {extension} {name}"), |b| {
            b.iter(|| write(&path, rows, styled));
        });
        write(&path, rows, styled);
        group.bench_function(format!("read {extension} {name}"), |b| {
            b.iter(|| read(&path, rows));
        });
    }
    group.finish();
}

criterion_group!(benches, core);
criterion_main!(benches);
