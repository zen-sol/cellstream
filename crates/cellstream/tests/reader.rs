//! Opening a Workbook for Streaming Read through the facade (spec §6, §7.2).
#![expect(clippy::panic, reason = "a test crate: a failure is a failing test")]

use std::borrow::Cow;
use std::fs::File;
use std::io::Cursor;
#[path = "common/files.rs"]
mod files;

use cellstream::{
    CellInput, CellRange, Color, CsvOptions, Date, DateTime, DocumentProperties, Duration,
    ErrorKind, ErrorValue, Format, ReadOptions, Reader, SheetVisibility, Style, Timestamp,
    Underline, Value, WriteOptions, Writer, open_path,
};
use files::{files, fixture};

// Spec §5.1, §6, §9.1: what the xlsx writer writes, the reader gives back.
#[test]
fn xlsx_values_read_back() {
    let date = Date::new(2024, 3, 1).unwrap();
    let date_time = DateTime::new(date, 13, 45, 30, 0).unwrap();
    let elapsed = Duration::from_micros(-90_000_000);
    let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
    writer.start_sheet("Values", &[]).unwrap();
    writer
        .add_row(
            0,
            [
                (0, CellInput::new(1.5)),
                (1, CellInput::new(true)),
                (2, CellInput::new(ErrorValue::from_code("#N/A"))),
                (4, CellInput::new(date)),
                (5, CellInput::new(date_time)),
                (6, CellInput::new(elapsed)),
            ],
            None,
        )
        .unwrap();
    writer
        .add_row(3, [(1, CellInput::new(-0.25))], None)
        .unwrap();
    // Spec §9.1: control characters, `_xHHHH_` text, a carriage return and
    // a repeated string go through the Shared Strings Table.
    let texts = ["città ✓", "a\u{1}b", "_x0041_", "line\r\nbreak", " spaced "];
    writer
        .add_row(
            4,
            texts
                .iter()
                .chain(&["città ✓"])
                .zip(0..)
                .map(|(text, column)| (column, CellInput::new(*text))),
            None,
        )
        .unwrap();
    let file = writer.finish().unwrap();
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet("Values").unwrap();
    let rows: Vec<cellstream::Row> = reader.rows().collect::<cellstream::Result<_>>().unwrap();
    let values: Vec<(u32, Vec<(u16, Value<'_>)>)> = rows
        .iter()
        .map(|row| {
            (
                row.index(),
                row.cells()
                    .map(|(column, cell)| (column, cell.value()))
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        values,
        [
            (
                0,
                vec![
                    (0, Value::Number(1.5)),
                    (1, Value::Bool(true)),
                    (2, Value::Error(ErrorValue::from_code("#N/A"))),
                    (4, Value::Date(date)),
                    (5, Value::DateTime(date_time)),
                    (6, Value::Duration(elapsed)),
                ]
            ),
            (3, vec![(1, Value::Number(-0.25))]),
            (
                4,
                texts
                    .iter()
                    .chain(&["città ✓"])
                    .zip(0..)
                    .map(|(text, column)| (column, Value::String(text)))
                    .collect()
            ),
        ]
    );
}

/// The Formula and `has_formula` of the Cell at `row`, `column` of the first
/// Sheet of `reader`.
fn formula_at<R: std::io::Read + std::io::Seek>(
    reader: &mut Reader<R>,
    row: u32,
    column: u16,
) -> cellstream::Result<(bool, Option<String>)> {
    reader.select_sheet(0)?;
    while let Some(found) = reader.next_row()? {
        if found.index() == row {
            let Some(cell) = found.get(column) else {
                panic!("no Cell at row {row}, column {column}");
            };
            return Ok((cell.has_formula(), cell.formula().map(Cow::into_owned)));
        }
    }
    panic!("no row {row}");
}

// Spec §5.2, §9.2: the Formulas the xls writer writes read back in
// Canonical Formula Syntax with their Cached Results; a String longer than
// a record goes on in Continue records, and an Empty Cached Result reads
// back as the empty String (both are "blank string" in xls).
#[test]
fn xls_formulas_read_back() {
    let long = "€".repeat(20_000);
    let formulas = [
        ("=SUM(A2,A3)", Value::Number(3.0), Value::Number(3.0)),
        ("=\"ab\"&\"c\"", Value::String("abc"), Value::String("abc")),
        (
            "=REPT(\"€\",20000)",
            Value::String(&long),
            Value::String(&long),
        ),
        ("=1<2", Value::Bool(true), Value::Bool(true)),
        (
            "=1/0",
            Value::Error(ErrorValue::Div0),
            Value::Error(ErrorValue::Div0),
        ),
        ("=\"\"", Value::String(""), Value::String("")),
        ("=1+1", Value::Empty, Value::String("")),
        (
            "='My Sheet'!A1:B2 Data!B2",
            Value::Number(0.0),
            Value::Number(0.0),
        ),
    ];
    let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer
        .add_row(
            0,
            formulas.iter().zip(0..).map(|((text, value, _), column)| {
                (column, CellInput::new(value.clone()).with_formula(text))
            }),
            None,
        )
        .unwrap();
    writer.start_sheet("My Sheet", &[]).unwrap();
    let file = writer.finish().unwrap();
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet("Data").unwrap();
    let row = reader.next_row().unwrap().unwrap();
    let read: Vec<(u16, Value<'_>, Option<String>)> = row
        .cells()
        .map(|(column, cell)| (column, cell.value(), cell.formula().map(Cow::into_owned)))
        .collect();
    let expected: Vec<(u16, Value<'_>, Option<String>)> = formulas
        .iter()
        .zip(0..)
        .map(|((text, _, value), column)| (column, value.clone(), Some((*text).to_owned())))
        .collect();
    assert_eq!(read, expected);
}

// Spec §9.2 (Q37, #523 8.17 R58): a 3D reference whose first Sheet comes
// after its last is swapped at `finish` in the order of the Sheets, also
// for a Sheet created after the Formula, and reads back in that order.
#[test]
fn xls_reversed_3d_references_read_back_in_sheet_order() {
    let formulas = [
        ("=SUM(Later:Data!A1)", "=SUM(Data:Later!A1)"),
        ("=SUM(Data:Later!A1)", "=SUM(Data:Later!A1)"),
        ("=SUM('My Sheet:Data'!B2)", "=SUM('Data:My Sheet'!B2)"),
    ];
    let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer
        .add_row(
            0,
            formulas
                .iter()
                .zip(0..)
                .map(|((text, _), column)| (column, CellInput::new(0.0).with_formula(text))),
            None,
        )
        .unwrap();
    writer.start_sheet("My Sheet", &[]).unwrap();
    writer.start_sheet("Later", &[]).unwrap();
    let file = writer.finish().unwrap();
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet("Data").unwrap();
    let row = reader.next_row().unwrap().unwrap();
    let read: Vec<String> = row
        .cells()
        .filter_map(|(_, cell)| cell.formula().map(Cow::into_owned))
        .collect();
    let expected: Vec<&str> = formulas.iter().map(|(_, read)| *read).collect();
    assert_eq!(read, expected);
}

// Spec §5.2, §9.1: the Formulas the xlsx writer writes read back in
// Canonical Formula Syntax, with spaces, line breaks, prefixes and
// `_xHHHH_` undone, and their Cached Results.
#[test]
fn xlsx_formulas_read_back() {
    let formulas = [
        ("=SUM( A2 , A3 )", Value::Number(3.0)),
        ("=SUM(A2,\r\nA3)", Value::Number(3.0)),
        ("=CONCAT(\"a\",\"b\")", Value::String("ab")),
        ("=_xlfn._xlws.FILTER(A2:A3,A2:A3>1)", Value::Number(2.0)),
        ("=LET(x,1,y,2,x+y)", Value::Number(3.0)),
        ("=\"_x0041_\"&\"<&>\"", Value::String("_x0041_<&>")),
        ("='My Sheet'!A1:B2 Data!B2", Value::Empty),
        ("=1+1", Value::Empty),
    ];
    let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer
        .add_row(
            0,
            formulas.iter().zip(0..).map(|((text, value), column)| {
                (column, CellInput::new(value.clone()).with_formula(text))
            }),
            None,
        )
        .unwrap();
    writer.start_sheet("My Sheet", &[]).unwrap();
    let file = writer.finish().unwrap();
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet("Data").unwrap();
    let row = reader.next_row().unwrap().unwrap();
    let read: Vec<(u16, Value<'_>, Option<String>)> = row
        .cells()
        .map(|(column, cell)| (column, cell.value(), cell.formula().map(Cow::into_owned)))
        .collect();
    let expected: Vec<(u16, Value<'_>, Option<String>)> = [
        "=SUM( A2 , A3 )",
        "=SUM(A2,\r\nA3)",
        "=CONCAT(\"a\",\"b\")",
        "=FILTER(A2:A3,A2:A3>1)",
        "=LET(x,1,y,2,x+y)",
        "=\"_x0041_\"&\"<&>\"",
        "='My Sheet'!A1:B2 Data!B2",
        "=1+1",
    ]
    .iter()
    .zip(&formulas)
    .zip(0..)
    .map(|((text, (_, value)), column)| (column, value.clone(), Some((*text).to_owned())))
    .collect();
    assert_eq!(read, expected);
}

// Spec §5.2: the Formulas of the phase 3 checklist at the limits of Excel,
// resaved by Excel desktop (`examples/xlsx_checklist.rs`, `formula_limits`):
// reading has no limits of Excel but the 64 levels of nesting;
// `_xlfn._LONGTEXT` and `_xlpm.` come off.
#[test]
fn excel_formula_limits_are_read() {
    let read = |name: &str| {
        let mut reader = open_path(fixture(name), ReadOptions::default()).unwrap();
        formula_at(&mut reader, 0, 1).unwrap()
    };
    let nested = |levels: usize| format!("{}1{}", "ABS(".repeat(levels), ")".repeat(levels));
    let arguments = (1..=255)
        .map(|n: u32| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    for (name, formula) in [
        (
            "excel-12-formula-8192-characters.xlsx",
            Some(format!("=11{}", "+1".repeat(4_095))),
        ),
        (
            "excel-13-formula-64-levels.xlsx",
            Some(format!("={}", nested(64))),
        ),
        ("excel-13-formula-65-levels.xlsx", None),
        (
            "excel-14-formula-255-arguments.xlsx",
            Some(format!("=SUM({arguments})")),
        ),
        (
            "excel-15-formula-255-character-constant.xlsx",
            Some(format!("=LEN(\"z{}\")", "y".repeat(254))),
        ),
        (
            "excel-15-formula-256-character-constant.xlsx",
            Some(format!("=LEN(\"z{}\")", "y".repeat(255))),
        ),
        ("excel-16-let-xlpm.xlsx", Some("=LET(x,1,x+1)".to_owned())),
    ] {
        assert_eq!(read(name), (true, formula), "{name}");
    }
}

// Spec §5.2: the Formulas of the phase 3 checklist resaved by Excel desktop
// (`excel-11-formulas.xlsx`, Formula in B from row 2): all of them
// translate, as Excel shows them.
#[test]
fn excel_merged_ranges_before_the_rows_are_read_though_excel_refuses_them() {
    for name in ["limits/merge-before.xlsx", "limits/merge-after.xlsx"] {
        let mut reader = open_path(fixture(name), ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        while reader.next_row().unwrap().is_some() {}
        let merged = reader.merged_ranges().unwrap();
        assert_eq!(merged, [CellRange::new(0, 0, 1, 1).unwrap()], "{name}");
    }
}

// What Excel does with the files of `limits/`, which `make-fixtures.ps1`
// writes (generation-log-limits.json, #792 10.9 R16): the writers take the
// Formulas and the Number Formats that Excel keeps and refuse the others.
#[test]
fn the_writers_keep_the_limits_of_excel() {
    let log = std::fs::read_to_string(fixture("generation-log-limits.json")).unwrap();
    let log: serde_json::Value = serde_json::from_str(log.trim_start_matches('\u{feff}')).unwrap();
    let files = &log["limits"];
    let written = |format, formula: Option<&str>, number_format: Option<String>| {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        let mut style = Style::default();
        style.number_format = number_format;
        let style = writer.add_style(style)?;
        writer.start_sheet("Probes", &[])?;
        let mut input = CellInput::new(1.0).with_style(style);
        if let Some(formula) = formula {
            input = input.with_formula(formula);
        }
        writer.add_row(0, [(0, input)], None)
    };

    for (name, format) in [
        ("prefixed-8192.xlsx", Format::Xlsx),
        ("prefixed-8193.xlsx", Format::Xlsx),
        ("escaped-8192.xlsx", Format::Xlsx),
        ("escaped-8193.xlsx", Format::Xlsx),
        ("formula-8191.ods", Format::Ods),
        ("formula-8192.ods", Format::Ods),
        ("formula-8193.ods", Format::Ods),
    ] {
        let path = fixture(&format!("limits/{name}"));
        let mut reader = open_path(path, ReadOptions::default()).unwrap();
        let (_, formula) = formula_at(&mut reader, 0, 0).unwrap();
        let result = written(format, Some(&formula.unwrap()), None);
        let kept = files[name]["hasFormula"] == true;
        assert_eq!(result.is_ok(), kept, "{name}: {result:?}");
    }

    let in_xls = files["conditions.xls"]["formats"].as_object().unwrap();
    assert_eq!(in_xls.len(), 17);
    for i in 0..in_xls.len() {
        let in_xlsx = &files[format!("condition-{i}.xlsx")];
        let number = in_xlsx["number"].as_str().unwrap();
        for (format, kept) in [
            (Format::Xlsx, in_xlsx["opened"] == true),
            (Format::Xls, in_xls[number] != "General"),
        ] {
            let result = written(format, None, Some(format!("[<={number}]0;0")));
            assert_eq!(result.is_ok(), kept, "{format:?} {number}: {result:?}");
        }
    }

    // In xls Excel takes 31 arguments of CONCAT and reopens them as
    // `#VALUE!`; 30 and the name are its 31 `cparams`.
    let mut reader = open_path(fixture("limits/concat.xls"), ReadOptions::default()).unwrap();
    let thirty = (1..=30).map(|n: u32| n.to_string()).collect::<Vec<_>>();
    let thirty = format!("=CONCAT({})", thirty.join(","));
    let (_, read) = formula_at(&mut reader, 0, 0).unwrap();
    assert_eq!(read, Some(thirty));
    let (_, read) = formula_at(&mut reader, 1, 0).unwrap();
    assert_eq!(read.as_deref(), Some("=#VALUE!"));
}

#[test]
fn excel_formulas_are_read() {
    let mut reader = open_path(fixture("excel-11-formulas.xlsx"), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut formulas = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        if let Some(cell) = row.get(1).filter(cellstream::CellRef::has_formula) {
            let formula = cell.formula();
            assert!(formula.is_some(), "row {}", row.index() + 1);
            formulas.push((row.index() + 1, formula.unwrap_or_default().into_owned()));
        }
    }
    assert_eq!(formulas.len(), 70);
    for (row, text) in [
        (2, "=data!A1"),
        (17, "=COUNTIF(data!A1:A3,\">1\")"),
        (31, "=data!A1:A2 data!A2:A3"),
        (40, "=SUM('data:Altro foglio'!B1)"),
        (53, "=#REF!+1"),
        (54, "='Altro foglio'!#REF!"),
        (59, "=SUM( data!A1, data!A2 )"),
        (60, "=CONCAT(\"a\",\"b\")"),
        (61, "=XLOOKUP(2,data!A1:A3,data!B1:B3)"),
        (62, "=SUM({1,2;3,4})"),
        (66, "=\"_x0041_\""),
        (68, "=XFE1"),
        (69, "=_xlfn.MYFUNCTION(1)"),
        (70, "=\"\""),
    ] {
        assert!(
            formulas.contains(&(row, text.to_owned())),
            "row {row}: {:?}",
            formulas.iter().find(|(at, _)| *at == row)
        );
    }
}

// Spec §5.2, §9.2: the shared Formulas Excel desktop writes
// (`formulas.xlsx`, D1:D5; `excel-11-formulas.xlsx`, D2:D41; the two
// ShrFmla of `excel-12-formulas.xls`, D2:D41 and D44:D52) give each Cell its
// own Formula.
#[test]
fn excel_shared_formulas_are_read() {
    let check = |r: u32| format!("=IF(B{r}=C{r},\"ok\",\"DIFF\")");
    for (name, first, last, expected) in [
        (
            "formulas.xlsx",
            1,
            5,
            (|r: u32| format!("=A{r}*10")) as fn(u32) -> String,
        ),
        ("excel-11-formulas.xlsx", 2, 41, check),
        ("excel-12-formulas.xls", 2, 41, check),
        ("excel-12-formulas.xls", 44, 52, check),
    ] {
        let mut reader = open_path(fixture(name), ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let mut formulas = Vec::new();
        while let Some(row) = reader.next_row().unwrap() {
            let at = row.index() + 1;
            if let Some(cell) = row.get(3).filter(|_| (first..=last).contains(&at)) {
                formulas.push((at, cell.formula().map(Cow::into_owned)));
            }
        }
        let wanted: Vec<_> = (first..=last).map(|r| (r, Some(expected(r)))).collect();
        assert_eq!(formulas, wanted, "{name}");
    }
}

/// A Cell as (row, column, Value, Formula).
type Shown = (u32, u16, String, Option<String>);
/// The Cells of a block and the texts of column D by row.
type Blocks = (Vec<Shown>, Vec<(u32, String)>);

/// The Cells of columns E and F of the Sheet `shared` of the fixture
/// `name`, and the texts of column D by row.
fn shared_blocks(name: &str) -> cellstream::Result<Blocks> {
    let mut reader = open_path(fixture(name), ReadOptions::default())?;
    reader.select_sheet("shared")?;
    let (mut cells, mut texts) = (Vec::new(), Vec::new());
    while let Some(row) = reader.next_row()? {
        if let Some(Value::String(text)) = row.get(3).map(|cell| cell.value()) {
            texts.push((row.index(), text.to_owned()));
        }
        for column in [4, 5] {
            if let Some(cell) = row.get(column) {
                cells.push((
                    row.index(),
                    column,
                    format!("{:?}", cell.value()),
                    cell.formula().map(Cow::into_owned),
                ));
            }
        }
    }
    Ok((cells, texts))
}

// Spec §5.2, §9.2: `shared-formulas-resaved.xls` holds as ShrFmla the
// blocks that the first save, `shared-formulas.xls`, holds as ordinary
// Formulas (README of the fixtures): every Cell reads the same Formula and
// Cached Result, and the first Cell of each block the text Excel was given
// in column D.
#[test]
fn excel_shared_formulas_of_xls_read_as_their_copies() {
    let (shared, texts) = shared_blocks("shared-formulas-resaved.xls").unwrap();
    let (ordinary, _) = shared_blocks("shared-formulas.xls").unwrap();
    assert_eq!(shared.len(), 139);
    assert_eq!(shared, ordinary);
    assert_eq!(texts.len(), 24);
    let differ: Vec<_> = texts
        .iter()
        .filter_map(|(row, text)| {
            let first = shared.iter().find(|cell| cell.0 == *row && cell.1 == 4)?;
            (first.3.as_deref() != Some(text.as_str())).then(|| (text.as_str(), first.3.clone()))
        })
        .collect();
    // Excel itself turns the area of `area-mixed` the right way round when
    // the Formula is entered.
    assert_eq!(
        differ,
        [("=SUM($A18:B$2)", Some("=SUM($A$2:B18)".to_owned()))]
    );
}

// Spec §5.2, §9.2: the array Formulas Excel desktop writes (`formulas.xlsx`
// and `formulas.xls`: CSE in E1:E5, dynamic in F1:F3) are in the top left
// Cell; the other Cells have their Cached Result and no Formula.
#[test]
fn excel_array_formulas_are_read() {
    for name in ["formulas.xlsx", "formulas.xls"] {
        let cells = array_cells(name).unwrap();
        let cell = |row: u32, column: u16, n: f64, formula: Option<&str>| {
            (
                row,
                column,
                format!("{:?}", Value::Number(n)),
                formula.is_some(),
                formula.map(str::to_owned),
            )
        };
        assert_eq!(
            cells,
            [
                cell(1, 4, 2.0, Some("=A1:A5*2")),
                cell(1, 5, 1.0, Some("=SEQUENCE(3)")),
                cell(2, 4, 4.0, None),
                cell(2, 5, 2.0, None),
                cell(3, 4, 6.0, None),
                cell(3, 5, 3.0, None),
                cell(4, 4, 8.0, None),
                cell(5, 4, 10.0, None),
            ],
            "{name}"
        );
    }
}

// Spec §9.2 (#738 9.5, #265): an area over every row and every column of
// the xls grid reads back as Excel shows it in `whole-grid.xls`
// (tests/files/excel/README.md, "Righe e colonne intere insieme in xls"):
// Excel itself writes `=A:IV` and shows `=$1:$65536`, and shows `=A:$IV`,
// with the `$` of the two columns different, as whole columns.
#[test]
fn whole_grid_areas_read_as_excel_shows_them() {
    let mut reader = open_path(fixture("whole-grid.xls"), ReadOptions::default()).unwrap();
    reader.select_sheet("probes").unwrap();
    let mut formulas = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        formulas.push(row.get(0).unwrap().formula().unwrap().into_owned());
    }
    assert_eq!(
        formulas,
        [
            "=$1:$65536",
            "=1:65536",
            "=$1:$65536",
            "=$1:$65536",
            "=A:$IV",
            "=$1:65536",
            "=data!$1:$65536",
            "=data!1:65536",
            "=ROWS(data!$1:$65536)",
            "=SUM(data!$1:$65536)",
            "=SUM(data!1:65536)",
            "=data!A:A",
            "=data!1:1",
            "=data!1:65536",
            "=data!$1:$65536",
        ]
    );
}

/// A Cell as (row from 1, column, Value, `has_formula`, Formula).
type ArrayCell = (u32, u16, String, bool, Option<String>);

/// The Cells of columns E and F of the first Sheet of the fixture `name`.
fn array_cells(name: &str) -> cellstream::Result<Vec<ArrayCell>> {
    let mut reader = open_path(fixture(name), ReadOptions::default())?;
    reader.select_sheet(0)?;
    let mut cells = Vec::new();
    while let Some(row) = reader.next_row()? {
        for column in [4, 5] {
            if let Some(cell) = row.get(column) {
                cells.push((
                    row.index() + 1,
                    column,
                    format!("{:?}", cell.value()),
                    cell.has_formula(),
                    cell.formula().map(Cow::into_owned),
                ));
            }
        }
    }
    Ok(cells)
}

/// Every Cell of the Sheet `sheet` of the fixture `name`.
fn all_cells(name: &str, sheet: &str) -> cellstream::Result<Vec<ArrayCell>> {
    let mut reader = open_path(fixture(name), ReadOptions::default())?;
    reader.select_sheet(sheet)?;
    let mut cells = Vec::new();
    while let Some(row) = reader.next_row()? {
        for (column, cell) in row.cells() {
            cells.push((
                row.index() + 1,
                column,
                format!("{:?}", cell.value()),
                cell.has_formula(),
                cell.formula().map(Cow::into_owned),
            ));
        }
    }
    Ok(cells)
}

// Spec §5.2, §9.2: the data tables and the array Formulas Excel desktop
// writes (`array-formulas`, README of the fixtures) read the same in xls
// and in xlsx.
#[test]
fn excel_array_formulas_and_data_tables_read_the_same_in_xls_and_xlsx() {
    let xls = all_cells("array-formulas.xls", "arrays").unwrap();
    let xlsx = all_cells("array-formulas.xlsx", "arrays").unwrap();
    assert_eq!(xls, xlsx);
}

// Spec §5.2 (#176): classic and dynamic array Formulas typed in Excel
// (`array-kinds`) read the same in xls and in xlsx.
#[test]
fn excel_classic_and_dynamic_arrays_read_the_same_in_xls_and_xlsx() {
    let xls = all_cells("array-kinds.xls", "kinds").unwrap();
    let xlsx = all_cells("array-kinds.xlsx", "kinds").unwrap();
    assert_eq!(xls, xlsx);
}

// Spec §5.2 (#366, #615): the intersection binds tighter than the union, as
// in Excel, which keeps the parentheses that were typed; `reference-operators`
// of the fixtures reads as Excel shows it in every File Format.
#[test]
fn excel_unions_and_intersections_read_as_typed_in_every_format() {
    for name in [
        "reference-operators.xlsx",
        "reference-operators.xls",
        "reference-operators.ods",
    ] {
        let mut reader = open_path(fixture(name), ReadOptions::default()).unwrap();
        reader.select_sheet("operators").unwrap();
        let mut formulas = Vec::new();
        while let Some(row) = reader.next_row().unwrap() {
            for (_, cell) in row.cells().filter(|(_, cell)| cell.has_formula()) {
                formulas.push(cell.formula().unwrap().into_owned());
            }
        }
        assert_eq!(
            formulas,
            [
                "=SUM((K1:K3,K1:K2 K2:K3))",
                "=SUM(((K1:K3,K1:K2) K2:K3))",
                "=SUM((K1:K2 K2:K3,K1:K3))",
                "=SUM((K1:K3,(K1:K2 K2:K3)))",
                "={TRUE,0}",
            ],
            "{name}"
        );
    }
}

/// The fills of `theme-colors.ods` as Excel desktop resolved them: rows 2–13
/// are the theme colors in the order of `XlThemeColor` (theme index 0, 1,
/// 2, 3, 4–11), columns B–I the tints 0, −0.5, −0.25, −0.1, 0.25, 0.4, 0.6,
/// 0.8.
const EXCEL_TINTS: [[&str; 8]; 12] = [
    [
        "FFFFFF", "808080", "BFBFBF", "E6E6E6", "FFFFFF", "FFFFFF", "FFFFFF", "FFFFFF",
    ],
    [
        "000000", "000000", "000000", "000000", "404040", "666666", "999999", "CCCCCC",
    ],
    [
        "E8E8E8", "747474", "ADADAD", "D0D0D0", "EDEDED", "F0F0F0", "F5F5F5", "FAFAFA",
    ],
    [
        "0E2841", "061320", "0B1D2F", "0D2339", "215C98", "2D7DCE", "70A8E0", "B8D3EF",
    ],
    [
        "156082", "0B3040", "104861", "135673", "229ACE", "44B3E1", "83CCEB", "C0E6F5",
    ],
    [
        "E97132", "7E350E", "BE5014", "E46018", "EE9564", "F1A983", "F7C7AC", "FBE2D5",
    ],
    [
        "196B24", "0D3512", "12501A", "165F20", "2BB73D", "47D359", "83E28E", "C1F0C8",
    ],
    [
        "0F9ED5", "074F69", "0C769E", "0E8DBE", "38BEF1", "61CBF3", "94DCF8", "CAEDFB",
    ],
    [
        "A02B93", "51154A", "782170", "8F2785", "CE4AC1", "D86DCD", "E49EDD", "F2CEEF",
    ],
    [
        "4EA72E", "275317", "3C7D22", "479629", "73CE51", "8ED973", "B5E6A2", "DAF2D0",
    ],
    [
        "467886", "233C43", "345A65", "3F6B78", "68A0B0", "86B3BF", "AECCD5", "D7E6EA",
    ],
    [
        "96607D", "4B303F", "71485E", "875670", "B3869D", "C19DB0", "D6BECB", "EBDEE4",
    ],
];

// Spec §5.3 (4.22): the theme colors with tints of `theme-colors.xlsx` give
// the RGB Excel writes in `theme-colors.ods`, but for 11 of 96 fills (all
// with a positive tint), off by at most 2 per channel: Excel's exact
// rounding is not known (futuro issue).
#[test]
fn theme_tints_are_those_of_excel() {
    let mut reader = open_path(fixture("theme-colors.xlsx"), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut fills = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        let at = row.index() + 1;
        let styles: Vec<_> = row
            .cells()
            .filter(|(column, _)| (1..=8).contains(column))
            .map(|(column, cell)| (column, cell.style()))
            .collect();
        for (column, style) in styles {
            if (2..=13).contains(&at) {
                fills.push((at, column, reader.style(style).unwrap().fill));
            }
        }
    }
    assert_eq!(fills.len(), 96);
    let mut off = Vec::new();
    for (row, column, fill) in fills {
        let excel = EXCEL_TINTS[row as usize - 2][usize::from(column) - 1];
        let fill = fill.unwrap();
        let ours = [fill.r(), fill.g(), fill.b()];
        #[expect(
            clippy::disallowed_methods,
            reason = "a constant of this test, not the text of a file"
        )]
        let channel = |at: usize| u8::from_str_radix(&excel[at..at + 2], 16).unwrap();
        let theirs = [channel(0), channel(2), channel(4)];
        if ours != theirs {
            let gap = ours
                .iter()
                .zip(theirs)
                .map(|(a, b)| a.abs_diff(b))
                .max()
                .unwrap();
            assert!(
                gap <= 2,
                "row {row} column {column}: {ours:02X?} vs {excel}"
            );
            off.push((row, column));
        }
    }
    assert_eq!(
        off,
        [
            (3, 5),
            (3, 6),
            (3, 7),
            (3, 8),
            (10, 5),
            (11, 5),
            (11, 6),
            (11, 7),
            (11, 8),
            (12, 5),
            (13, 5)
        ]
    );
}

// Spec §9.1 (4.22, 4.23): the new Error Values Excel desktop writes as Rich
// Values (`rich-errors.xlsx`: `<v>#VALUE!</v>` with `vm`) read as the error
// of their `errorType`, as Cached Results and as values; the Formulas with
// `#` and `@` read as Excel shows them.
#[test]
fn excel_rich_errors_are_read() {
    let mut reader = open_path(fixture("rich-errors.xlsx"), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut cells = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        let at = row.index() + 1;
        for (column, cell) in row.cells() {
            if [1, 7, 9].contains(&column) && at > 1 {
                cells.push((
                    at,
                    column,
                    format!("{:?}", cell.value()),
                    cell.formula().map(Cow::into_owned),
                ));
            }
        }
    }
    let error = |e: ErrorValue| format!("{:?}", Value::Error(e));
    let number = |n: f64| format!("{:?}", Value::Number(n));
    let some = |f: &str| Some(f.to_owned());
    assert_eq!(
        cells,
        [
            (2, 1, error(ErrorValue::Spill), some("=SEQUENCE(1,2)")),
            (2, 7, number(2.0), some("=D2:D4+@F2:F4")),
            (3, 1, number(2.0), some("=D2:D4")),
            (3, 7, number(3.0), None),
            (3, 9, number(1.0), some("=SEQUENCE(@D2:D4)")),
            (
                4,
                1,
                error(ErrorValue::Calc),
                some("=FILTER(D2:D4,D2:D4>100)")
            ),
            (4, 7, number(4.0), None),
            (4, 9, number(2.0), None),
            (5, 1, number(6.0), some("=SUM(F2#)")),
            (6, 1, error(ErrorValue::Spill), None),
            (7, 1, error(ErrorValue::Calc), None),
            (8, 1, number(3.0), some("=SUM(D2,\r\nD3)")),
            (9, 1, error(ErrorValue::Value), some("=INDEX(D2:D4,0)")),
        ]
    );
}

// Spec §6, §9.0, §9.2: the Sheets of `sheets.xls`, saved by Excel desktop
// (fixture README: names with spaces and beyond ASCII, hidden and very
// hidden), in their order; one is chosen by name. The rows come in 4.28.
#[test]
fn excel_xls_sheets_are_listed() {
    let mut reader = open_path(fixture("sheets.xls"), ReadOptions::default()).unwrap();
    assert_eq!(reader.format(), Format::Xls);
    let sheets: Vec<_> = reader
        .sheets()
        .unwrap()
        .iter()
        .map(|sheet| (sheet.name().to_owned(), sheet.visibility()))
        .collect();
    let visible = SheetVisibility::Visible;
    assert_eq!(
        sheets,
        [
            ("first".to_owned(), visible),
            ("Foglio con spazi".to_owned(), visible),
            ("àèé 日本".to_owned(), visible),
            ("empty".to_owned(), visible),
            ("hidden".to_owned(), SheetVisibility::Hidden),
            ("veryhidden".to_owned(), SheetVisibility::VeryHidden),
            ("corner".to_owned(), visible),
        ]
    );
    // Spec §6: the index of the chosen Sheet, for a name in any case too.
    assert_eq!(reader.select_sheet("CORNER").unwrap(), 6);
    assert_eq!(reader.select_sheet(2).unwrap(), 2);
}

// Spec §9.1, §9.2 (#74): in `empty-string`, saved by Excel desktop, A1 is an
// empty String and A2 nothing, and B says what ISBLANK gives: for Excel an
// empty String is not blank, so a Writer writes it as an Empty Cell.
#[test]
fn an_empty_string_is_not_blank_in_excel() {
    for format in ["xlsx", "xls", "ods"] {
        let path = fixture(&format!("empty-string.{format}"));
        let mut reader = open_path(path, ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        assert_eq!(row.get(0).unwrap().value(), Value::String(""), "{format}");
        assert_eq!(row.get(1).unwrap().value(), Value::Bool(false), "{format}");
        let row = reader.next_row().unwrap().unwrap();
        assert!(row.get(0).is_none(), "{format}");
        assert_eq!(row.get(1).unwrap().value(), Value::Bool(true), "{format}");
    }
    for format in [Format::Xlsx, Format::Xls, Format::Ods] {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        writer.start_sheet("S", &[]).unwrap();
        let cells = [(0, CellInput::new("")), (1, CellInput::new(true))];
        writer.add_row(0, cells, None).unwrap();
        let file = Cursor::new(writer.finish().unwrap());
        let mut reader = Reader::open(file, ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        assert!(row.get(0).is_none(), "{format:?}");
    }
}

// Spec §9.2 (#64): a LabelSst to an empty entry of the SST reads as an empty
// String with any versions in the BOF; Excel desktop opens it with 7
// (`empty-sst-bof7.xls`) and not with 0.
#[test]
fn an_empty_entry_of_the_sst_is_read_with_any_versions_of_the_bof() {
    for name in ["empty-sst-bof7.xls", "empty-sst-bof0.xls"] {
        let mut reader = open_path(fixture(name), ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        assert_eq!(row.get(0).unwrap().value(), Value::String(""), "{name}");
        assert_eq!(row.get(2).unwrap().value(), Value::String("x"), "{name}");
    }
}

// Spec §5.2, §9 (#174): references to a Workbook that cannot be reached give
// the Value the file holds and no Formula: a stale 42 as cellstream finds it,
// and `#REF!` or `#NAME?` once Excel desktop has saved it
// (`external-links-resaved`).
#[test]
fn a_reference_to_another_workbook_gives_its_value_only() {
    let stale = [const { Value::Number(42.0) }; 3];
    let resaved = [
        Value::Error(ErrorValue::Ref),
        Value::Error(ErrorValue::Ref),
        Value::Error(ErrorValue::Name),
    ];
    for (name, values) in [
        ("external-links.xlsx", &stale),
        ("external-links-cache.xlsx", &stale),
        ("external-links-resaved.xlsx", &resaved),
        ("external-links-resaved.xls", &resaved),
        ("external-links-resaved.ods", &resaved),
    ] {
        let mut reader = open_path(fixture(name), ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        for (column, value) in values.iter().enumerate() {
            let cell = row.get(u16::try_from(column).unwrap()).unwrap();
            assert_eq!(&cell.value(), value, "{name} {column}");
            assert_eq!(cell.formula(), None, "{name} {column}");
        }
    }
}

// Spec §5.3.1 (#631): in `text-sections.xlsx`, saved by Excel desktop, each
// row has a Number Format in A and, in B, a Cell with it, General where Excel
// refuses it: `@` is only in the last section. Every Writer accepts and
// refuses the same formats; what Excel shows is in the README of the
// fixtures. In `text-sections-by-sign.xlsx` Excel opened an ods that applies
// the first section of `0;-0;@` with `value()>0`, as cellstream writes it,
// and took it for the same format.
#[test]
fn a_text_section_is_only_the_last_one_as_in_excel() {
    let formats = |name: &str| {
        let mut reader = open_path(fixture(name), ReadOptions::default()).unwrap();
        reader.select_sheet("sections").unwrap();
        let mut rows = Vec::new();
        while let Some(row) = reader.next_row().unwrap() {
            let Some(Value::String(typed)) = row.get(0).map(|cell| cell.value()) else {
                panic!("a row without its format");
            };
            rows.push((typed.to_owned(), row.get(1).unwrap().style()));
        }
        rows.into_iter()
            .map(|(typed, id)| {
                let kept = reader.style(id).unwrap().number_format.as_deref();
                (typed, kept.unwrap_or("General").to_owned())
            })
            .collect::<Vec<_>>()
    };
    let excel = formats("text-sections.xlsx");
    assert_eq!(excel.len(), 22);
    let refused = excel.iter().filter(|(_, kept)| kept == "General");
    assert_eq!(refused.count(), 10);
    for (typed, kept) in &excel {
        let mut style = cellstream::Style::default();
        style.number_format = Some(typed.clone());
        for format in [Format::Xlsx, Format::Xls, Format::Ods] {
            let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
            let accepted = writer.add_style(style.clone()).is_ok();
            assert_eq!(accepted, kept != "General", "{typed} in {format:?}");
        }
    }
    // Excel quotes there the `-` that it escapes in the other file.
    let by_sign = formats("text-sections-by-sign.xlsx");
    for ((typed, kept), (_, reread)) in excel.iter().zip(&by_sign) {
        assert_eq!(&reread.replace("\"-\"", "\\-"), kept, "{typed}");
    }
}

// Spec §5.2, §6 (#601): `sheet-names.xlsx`, saved by Excel desktop, has a
// pair of names in A and B of each row and in C whether Excel takes them for
// the same Sheet. The uniqueness of names, the Sheets that Formulas cite and
// the selection by name agree with it, but for the declared differences.
#[test]
fn sheet_names_are_the_same_as_in_excel() {
    let mut reader = open_path(fixture("sheet-names.xlsx"), ReadOptions::default()).unwrap();
    reader.select_sheet("names").unwrap();
    let mut different = Vec::new();
    let mut rows = 0;
    while let Some(row) = reader.next_row().unwrap() {
        let values: Vec<Value<'_>> = row.cells().map(|(_, cell)| cell.value()).collect();
        let [Value::String(a), Value::String(b), Value::Bool(excel)] = values[..] else {
            panic!("{values:?}");
        };
        rows += 1;
        let writer = || {
            let mut writer =
                cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
            writer.start_sheet(a, &[]).unwrap();
            writer
        };
        let same = writer().start_sheet(b, &[]).is_err();

        let mut citing = writer();
        let formula = format!("='{b}'!B1");
        let cell = CellInput::new(Value::Empty).with_formula(&formula);
        citing.add_row(0, [(0, cell)], None).unwrap();
        assert_eq!(citing.finish().is_ok(), same, "{a} cited as {b}");

        let file = Cursor::new(writer().finish().unwrap());
        let mut written = Reader::open(file, ReadOptions::default()).unwrap();
        assert_eq!(written.select_sheet(b).is_ok(), same, "{a} chosen as {b}");

        if same != excel {
            different.push((a.to_owned(), b.to_owned(), same));
        }
    }
    assert_eq!(rows, 38);
    let expected = [
        ("25 \u{398}", "25 \u{3f4}", true),
        ("26 \u{395}", "26 \u{3f5}", false),
        ("27 \u{1fbe}", "27 \u{399}", false),
        ("35 \u{10d0}", "35 \u{1c90}", true),
        ("36 \u{13a0}", "36 \u{ab70}", true),
        ("37 \u{261}", "37 \u{a7ac}", true),
        ("38 \u{10428}", "38 \u{10400}", true),
    ]
    .map(|(a, b, same)| (a.to_owned(), b.to_owned(), same));
    assert_eq!(different, expected);
}

// Spec §9.1, §10.2: `excel-07-shared-strings.xlsx`, written by the phase 2
// checklist and resaved by Excel desktop: 5000 rows with a long string in A
// and one of seven repeated strings in B; with the smallest Memory Budget
// the Shared Strings Table spills to disk.
#[test]
fn excel_shared_strings_read_back() {
    for budget in [
        ReadOptions::default(),
        ReadOptions::default().memory_budget(1024 * 1024),
    ] {
        let mut reader = open_path(fixture("excel-07-shared-strings.xlsx"), budget).unwrap();
        reader.select_sheet("Strings").unwrap();
        let mut count = 0_u32;
        while let Some(row) = reader.next_row().unwrap() {
            let index = row.index();
            let repeat = usize::try_from(index % 40 * 100 + 1).unwrap();
            let long = format!("row {index:05} {}", "x".repeat(repeat));
            let shared = format!("repeated {}", index % 7);
            let values: Vec<Value<'_>> = row.cells().map(|(_, cell)| cell.value()).collect();
            assert_eq!(
                values,
                [Value::String(&long), Value::String(&shared)],
                "row {index}"
            );
            count += 1;
        }
        assert_eq!(count, 5000);
    }
}

// Spec §5.3: the Styles of the Cells of `styles.xlsx`, saved by Excel
// desktop: the fills in RGB, accent1 with tint (as `styles.ods` shows it)
// and indexed, and the font of the fixture README.
#[test]
fn excel_xlsx_cell_styles_are_read() {
    let mut reader = open_path(fixture("styles.xlsx"), ReadOptions::default()).unwrap();
    let sheets = reader.sheets().unwrap().len();
    let mut ids = Vec::new();
    for index in 0..sheets {
        reader.select_sheet(index).unwrap();
        while let Some(row) = reader.next_row().unwrap() {
            ids.extend(row.cells().map(|(_, cell)| cell.style()));
        }
    }
    let style = |id: &cellstream::StyleId| reader.style(*id).unwrap().clone();
    let styles: Vec<cellstream::Style> = ids.iter().map(style).collect();
    for fill in [
        Color::rgb(0xFF, 0xC0, 0x00),
        Color::rgb(0x44, 0xB3, 0xE1),
        Color::rgb(0xFF, 0x00, 0x00),
    ] {
        assert!(
            styles.iter().any(|style| style.fill == Some(fill)),
            "{fill}"
        );
    }
    assert!(styles.iter().any(|style| style.font.bold == Some(true)));
    assert!(
        styles
            .iter()
            .any(|style| style.font.underline == Some(Underline::Double))
    );
    assert!(
        styles
            .iter()
            .any(|style| style.number_format.as_deref() == Some("[mm]:ss"))
    );
}

// Spec §9.1: the rows of every xlsx fixture read to the end.
#[test]
fn excel_xlsx_rows_read_to_the_end() {
    let names: Vec<String> = files(&fixture(""), &["xlsx", "xlsm"])
        .iter()
        .filter_map(|path| path.strip_prefix(fixture("")).ok())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    assert!(names.len() > 20);
    // Spec §9.0, [MS-OFFCRYPTO] 2.3.4: those Excel encrypted are refused.
    let encrypted = [
        "protection-encrypted.xlsx",
        "protection-encrypted-255.xlsx",
        "protection-encrypted-written-resaved.xlsx",
    ];
    for name in encrypted {
        assert_eq!(
            kind(open_path(fixture(name), ReadOptions::default())),
            ErrorKind::Encrypted
        );
    }
    for name in names
        .iter()
        .filter(|name| !encrypted.contains(&name.as_str()))
    {
        let mut reader = open_path(fixture(name), ReadOptions::default())
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let sheets = reader.sheets().unwrap().len();
        let mut rows = 0;
        for index in 0..sheets {
            reader.select_sheet(index).unwrap();
            while reader
                .next_row()
                .unwrap_or_else(|error| panic!("{name}: {error}"))
                .is_some()
            {
                rows += 1;
            }
        }
        assert!(rows > 0, "{name}");
    }
}

// Spec §5.6: `excel-01-properties.xlsx`, written by the phase 2 checklist
// and resaved by Excel desktop, which set the last author to `cellstream`
// and the modification date to when it saved (2026-11-20T18:25:00Z).
#[test]
fn excel_properties_are_read() {
    let mut reader =
        open_path(fixture("excel-01-properties.xlsx"), ReadOptions::default()).unwrap();
    let properties = reader.properties().unwrap();
    assert_eq!(properties.title.as_deref(), Some("Titolo è € 日本語"));
    assert_eq!(properties.subject.as_deref(), Some("Oggetto con emoji 😀"));
    assert_eq!(properties.author.as_deref(), Some("Autore Àccentato"));
    assert_eq!(properties.keywords.as_deref(), Some("uno, due, tre"));
    assert_eq!(
        properties.description.as_deref(),
        Some("Descrizione\nsu due righe")
    );
    assert_eq!(properties.last_modified_by.as_deref(), Some("cellstream"));
    assert_eq!(
        properties.created,
        Some(Timestamp::from_unix_seconds(1_709_296_496))
    );
    assert_eq!(
        properties.modified,
        Some(Timestamp::from_unix_seconds(1_795_199_100))
    );
}

// Spec §5.6: the properties the xlsx writer writes, the reader gives back,
// the empty string and the carriage return included; without them, none.
#[test]
fn xlsx_properties_read_back() {
    let mut written = DocumentProperties::default();
    written.title = Some("Title\r\nwith a return".into());
    written.subject = Some(String::new());
    written.keywords = Some("a, b".into());
    written.created = Some(Timestamp::from_unix_seconds(-11_644_473_600));
    written.modified = Some(Timestamp::from_unix_seconds(253_402_300_799));
    for properties in [written, DocumentProperties::default()] {
        let options = WriteOptions::default().properties(properties.clone());
        let mut writer = cellstream::xlsx::Writer::create(Vec::new(), options).unwrap();
        writer.start_sheet("S", &[]).unwrap();
        let file = writer.finish().unwrap();
        let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
        assert_eq!(reader.properties().unwrap(), properties);
    }
}

// Spec §5.4: `excel-05-widths.xlsx`, written by the phase 2 checklist with
// 0, 0.5, 1, 2, 8.43, 10, 15.5, 50, 100 and 255 characters and resaved by
// Excel desktop, gives the pixels of the fixture README; the default 8.43
// has no explicit width.
#[test]
fn excel_column_widths_are_read() {
    let mut reader = open_path(fixture("excel-05-widths.xlsx"), ReadOptions::default()).unwrap();
    reader.select_sheet("Widths").unwrap();
    let widths = reader.column_widths().unwrap();
    let pixels: Vec<Option<u16>> = (0..10).map(|column| widths.get_pixels(column)).collect();
    assert_eq!(
        pixels,
        [
            Some(0),
            Some(6),
            Some(12),
            Some(19),
            None,
            Some(75),
            Some(114),
            Some(355),
            Some(705),
            Some(1790)
        ]
    );
    assert_eq!(widths.get(9), Some(255.0));
    assert_eq!(widths.get(5), Some(10.0));
}

// Spec §5.5: `excel-06-merged.xlsx`, written by the phase 2 checklist and
// resaved by Excel desktop, gives back its merged ranges after the rows.
#[test]
fn excel_merged_ranges_are_read() {
    let mut reader = open_path(fixture("excel-06-merged.xlsx"), ReadOptions::default()).unwrap();
    reader.select_sheet("Merged").unwrap();
    while reader.next_row().unwrap().is_some() {}
    let range = |a, b, c, d| CellRange::new(a, b, c, d).unwrap();
    let mut merged = reader.merged_ranges().unwrap().to_vec();
    merged.sort_by_key(|r| (r.first_row(), r.first_column()));
    assert_eq!(
        merged,
        [
            range(0, 0, 0, 3),
            range(2, 0, 5, 0),
            range(2, 2, 4, 4),
            range(9, 0, 1999, 25)
        ]
    );
    reader.select_sheet("Many merges").unwrap();
    while reader.next_row().unwrap().is_some() {}
    let many = reader.merged_ranges().unwrap();
    assert_eq!(many.len(), 1100);
    assert!(
        many.iter().all(|r| r.first_column() == 0
            && r.last_column() == 1
            && r.first_row() == r.last_row())
    );
}

// Spec §9.0, §9.1: the Sheets of a Workbook resaved by Excel desktop, in
// order, with names that need escaping in XML; each can be selected.
#[test]
fn excel_xlsx_sheets_are_listed_and_selected() {
    let mut reader = open_path(fixture("excel-09-limits.xlsx"), ReadOptions::default()).unwrap();
    assert_eq!(reader.format(), Format::Xlsx);
    let names: Vec<(String, SheetVisibility)> = reader
        .sheets()
        .unwrap()
        .iter()
        .map(|sheet| (sheet.name().to_owned(), sheet.visibility()))
        .collect();
    let expected = [
        "Corners",
        "Name with spaces",
        "Àccénti 日本",
        "Thirty-one characters, exactly!",
        "A & B <C>",
        "Empty",
    ];
    assert_eq!(
        names,
        expected.map(|name| (name.to_owned(), SheetVisibility::Visible))
    );
    for name in expected {
        reader.select_sheet(name).unwrap();
    }
    for name in [
        "excel-01-properties.xlsx",
        "excel-11-formulas.xlsx",
        "macro.xlsm",
        "dates-1904.xlsx",
    ] {
        let mut reader = open_path(fixture(name), ReadOptions::default()).unwrap();
        let count = reader.sheets().unwrap().len();
        assert!(count > 0, "{name}");
        for index in 0..count {
            reader.select_sheet(index).unwrap();
        }
    }
}

fn kind<T>(result: cellstream::Result<T>) -> ErrorKind {
    match result {
        Ok(_) => panic!("opening succeeded"),
        Err(error) => error.kind(),
    }
}

// Spec §10.1: a Memory Budget below 1 MiB is refused when opening.
#[test]
fn a_budget_below_one_mib_is_a_usage_error() {
    let options = ReadOptions::default().memory_budget(1024 * 1024 - 1);
    let source = File::open(fixture("excel-01-properties.xlsx")).unwrap();
    assert_eq!(
        kind(Reader::open(source, options.clone())),
        ErrorKind::Usage
    );
    assert_eq!(
        kind(open_path(
            fixture("excel-01-properties.xls"),
            options.clone()
        )),
        ErrorKind::Usage
    );
    let csv = options.format(Format::Csv);
    assert_eq!(
        kind(Reader::open_csv(Cursor::new(b"a\r\n"), csv)),
        ErrorKind::Usage
    );
}

// Spec §6, §8.2: a Sheet is read only after select_sheet, and merged_ranges
// only after its last row; every File Format says so with the same words.
#[test]
fn every_format_reports_the_order_of_the_calls_with_the_same_message() {
    let message = |result: cellstream::Result<()>| result.unwrap_err().to_string();
    let csv = |content: &'static [u8]| {
        let options = ReadOptions::default().format(Format::Csv);
        Reader::open_csv(Cursor::new(content), options).unwrap()
    };
    let opened: Vec<Box<dyn Fn() -> Reader<_>>> = vec![
        Box::new(|| {
            open_path(fixture("excel-01-properties.xlsx"), ReadOptions::default()).unwrap()
        }),
        Box::new(|| open_path(fixture("excel-01-properties.xls"), ReadOptions::default()).unwrap()),
        Box::new(|| open_path(fixture("styles.ods"), ReadOptions::default()).unwrap()),
    ];
    for open in &opened {
        assert_eq!(
            message(open().next_row().map(drop)),
            "next_row needs a Sheet chosen with select_sheet"
        );
        assert_eq!(
            message(open().column_widths().map(drop)),
            "column_widths needs a Sheet chosen with select_sheet"
        );
        assert_eq!(
            message(open().merged_ranges().map(drop)),
            "merged_ranges needs a Sheet chosen with select_sheet"
        );
        let mut reader = open();
        reader.select_sheet(0).unwrap();
        assert_eq!(
            message(reader.merged_ranges().map(drop)),
            "merged_ranges comes after the last row of the Sheet"
        );
    }
    assert_eq!(
        message(csv(b"a\r\n").merged_ranges().map(drop)),
        "merged_ranges needs a Sheet chosen with select_sheet"
    );
    let mut reader = csv(b"a\r\n");
    reader.select_sheet(0).unwrap();
    assert_eq!(
        message(reader.merged_ranges().map(drop)),
        "merged_ranges comes after the last row of the Sheet"
    );
}

// Spec §6: a path that does not exist is an error of the operating system.
#[test]
fn a_missing_path_is_io() {
    let missing = fixture("does-not-exist.xlsx");
    assert_eq!(
        kind(open_path(missing, ReadOptions::default())),
        ErrorKind::Io
    );
}

/// The first row of `reader`, as (index, the text of its Cells).
fn first_row<R: std::io::Read + std::io::Seek>(
    reader: &mut Reader<R>,
) -> cellstream::Result<Option<(u32, Vec<String>)>> {
    reader.select_sheet(0)?;
    Ok(reader.next_row()?.map(|row| {
        let texts = row
            .cells()
            .map(|(_, cell)| match cell.value() {
                Value::String(text) => text.to_owned(),
                other => panic!("not a String: {other:?}"),
            })
            .collect();
        (row.index(), texts)
    }))
}

// Spec §6, §9.4: a declared csv is read by open_csv, open and open_path,
// as the Csv variant of the facade.
#[test]
fn a_declared_csv_is_read() {
    let csv = ReadOptions::default().format(Format::Csv);
    let expected = Some((0, vec!["a".to_owned(), "b".to_owned()]));
    let mut reader = Reader::open_csv(Cursor::new(b"a,b\r\n"), csv.clone()).unwrap();
    assert_eq!(reader.format(), Format::Csv);
    assert!(matches!(reader, Reader::Csv(_)));
    assert_eq!(first_row(&mut reader).unwrap(), expected);
    let mut reader = Reader::open(Cursor::new(b"a,b\r\n"), csv.clone()).unwrap();
    assert_eq!(first_row(&mut reader).unwrap(), expected);
    let options = csv.csv(CsvOptions::default().delimiter(';'));
    let mut reader = open_path(fixture("values-utf8.csv"), options).unwrap();
    assert_eq!(
        first_row(&mut reader).unwrap(),
        Some((0, vec!["string ascii".to_owned(), "hello".to_owned()]))
    );
}

// Spec §9.4 Q6: with Type Inference, open_csv gives a Number for the form
// the writer produces and a String for the rest.
#[test]
fn open_csv_infers_numbers() {
    let options = ReadOptions::default().csv(CsvOptions::default().infer_types(true));
    let mut reader = Reader::open_csv(Cursor::new(b"-1.5E-07,01,7\r\n"), options).unwrap();
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap();
    let values: Vec<_> = row.cells().map(|(_, cell)| cell.value()).collect();
    assert_eq!(
        values,
        [
            Value::Number(-1.5e-7),
            Value::String("01"),
            Value::Number(7.0)
        ]
    );
}

// Spec §9.4: with Type Inference, open_csv also gives the Bool, Error
// Value, Date, DateTime and Duration of the forms the writer produces.
#[test]
fn open_csv_infers_the_other_types() {
    let options = ReadOptions::default().csv(CsvOptions::default().infer_types(true));
    let input = b"true,#n/a,2024-03-01,2024-03-01 13:45:00.5,-36:30:00,12:30\r\n";
    let mut reader = Reader::open_csv(Cursor::new(input), options).unwrap();
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap();
    let values: Vec<_> = row.cells().map(|(_, cell)| cell.value()).collect();
    let date = Date::new(2024, 3, 1).unwrap();
    assert_eq!(
        values,
        [
            Value::Bool(true),
            Value::Error(ErrorValue::Na),
            Value::Date(date),
            Value::DateTime(DateTime::new(date, 13, 45, 0, 500_000).unwrap()),
            Value::Duration(Duration::from_micros(-131_400_000_000)),
            Value::String("12:30"),
        ]
    );
}

// Spec §9.4: without Seek, a csv is read by csv::Reader, with the same
// methods.
#[test]
fn a_csv_without_seek_is_read_by_the_csv_reader() {
    let mut reader =
        cellstream::csv::Reader::open(&b"a\r\n\r\nb\r\n"[..], ReadOptions::default()).unwrap();
    assert_eq!(reader.sheets().unwrap()[0].name(), "Sheet1");
    reader.select_sheet("Sheet1").unwrap();
    let indices: Vec<u32> = reader.rows().map(|row| row.unwrap().index()).collect();
    assert_eq!(indices, [0, 2]);
}

// Spec §6, §9.0, §9.3: the Sheets of `sheets.xlsx` converted by
// LibreOffice, in their order; hidden and very hidden are both Hidden, as
// ods has no "very hidden" (Q9). Each can be selected.
#[test]
fn libreoffice_ods_sheets_are_listed_and_selected() {
    let path = fixture("../libreoffice/sheets.ods");
    let mut reader = open_path(&path, ReadOptions::default()).unwrap();
    assert_eq!(reader.format(), Format::Ods);
    let sheets: Vec<_> = reader
        .sheets()
        .unwrap()
        .iter()
        .map(|sheet| (sheet.name().to_owned(), sheet.visibility()))
        .collect();
    let visible = SheetVisibility::Visible;
    let expected = [
        ("first", visible),
        ("Foglio con spazi", visible),
        ("àèé 日本", visible),
        ("empty", visible),
        ("hidden", SheetVisibility::Hidden),
        ("veryhidden", SheetVisibility::Hidden),
        ("corner", visible),
    ];
    assert_eq!(
        sheets,
        expected.map(|(name, visibility)| (name.to_owned(), visibility))
    );
    for (name, _) in expected {
        reader.select_sheet(name).unwrap();
    }
    // Spec §6: the declared format must match the content.
    let ods = ReadOptions::default().format(Format::Ods);
    assert_eq!(open_path(&path, ods.clone()).unwrap().format(), Format::Ods);
    let file = File::open(&path).unwrap();
    assert_eq!(
        cellstream::ods::Reader::open(file, ods)
            .unwrap()
            .sheets()
            .unwrap()
            .len(),
        7
    );
}

// Spec §6, §7.2: csv is always declared, and unknown content is not
// supported.
#[test]
fn unknown_content_is_unsupported() {
    for path in ["values-utf8.csv", "README.md"] {
        assert_eq!(
            kind(open_path(fixture(path), ReadOptions::default())),
            ErrorKind::UnsupportedFormat,
            "{path}"
        );
    }
    assert_eq!(
        kind(Reader::open(
            Cursor::new(Vec::new()),
            ReadOptions::default()
        )),
        ErrorKind::UnsupportedFormat
    );
}

// Spec §6: a declared format other than the content is a usage error;
// open_csv only reads csv.
#[test]
fn a_declared_format_that_does_not_match_is_a_usage_error() {
    let xls = ReadOptions::default().format(Format::Xls);
    assert_eq!(
        kind(open_path(fixture("excel-01-properties.xlsx"), xls.clone())),
        ErrorKind::Usage
    );
    let xlsx = ReadOptions::default().format(Format::Xlsx);
    assert_eq!(
        kind(open_path(fixture("excel-01-properties.xls"), xlsx.clone())),
        ErrorKind::Usage
    );
    assert_eq!(
        kind(open_path(fixture("styles.ods"), xlsx.clone())),
        ErrorKind::Usage
    );
    assert_eq!(
        kind(Reader::open_csv(Cursor::new(b"a\r\n"), xlsx.clone())),
        ErrorKind::Usage
    );
    // The Readers of one File Format check the declared one too (#343).
    let xls_file = || File::open(fixture("excel-01-properties.xls")).unwrap();
    assert_eq!(
        kind(cellstream::xls::Reader::open(xls_file(), xlsx)),
        ErrorKind::Usage
    );
    assert!(cellstream::xls::Reader::open(xls_file(), xls).is_ok());
}

/// Reads all of the file at `path`, in any File Format: the Document
/// Properties, then each Sheet with its column widths, every Cell with its
/// Value and Formula, and its merged ranges. Gives the Cells whose Formula
/// cannot be translated, as (Sheet, row, column).
fn read_all(path: &std::path::Path) -> cellstream::Result<Vec<(String, u32, u16)>> {
    let mut reader = open_path(path, ReadOptions::default())?;
    reader.properties()?;
    let names: Vec<String> = reader
        .sheets()?
        .iter()
        .map(|sheet| sheet.name().to_owned())
        .collect();
    let mut untranslated = Vec::new();
    for (at, name) in names.iter().enumerate() {
        reader.select_sheet(at)?;
        reader.column_widths()?;
        while let Some(row) = reader.next_row()? {
            for (column, cell) in row.cells() {
                let _ = cell.value();
                if cell.has_formula() && cell.formula().is_none() {
                    untranslated.push((name.clone(), row.index(), column));
                }
            }
        }
        reader.merged_ranges()?;
    }
    Ok(untranslated)
}

/// Reads to the end every fixture with the extension `extension` (spec
/// §9): gives how many there are, and the Cells whose Formula cannot be
/// translated, as "file Sheet row column", sorted. The encrypted fixtures
/// must give `Encrypted`; any other error fails.
fn read_every_fixture(extension: &str) -> (usize, Vec<String>) {
    let mut untranslated = Vec::new();
    let paths = files(&fixture(""), &[extension]);
    for path in &paths {
        let name = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        match read_all(path) {
            Ok(cells) => untranslated.extend(
                cells
                    .into_iter()
                    .map(|(sheet, row, column)| format!("{name} {sheet} {row} {column}")),
            ),
            Err(error) if name.starts_with("protection-encrypted") => {
                assert_eq!(error.kind(), ErrorKind::Encrypted);
            }
            Err(error) => panic!("{name}: {error}"),
        }
    }
    untranslated.sort();
    (paths.len(), untranslated)
}

// Spec §9.2: every xls fixture saved by Excel desktop reads to the end,
// all its Sheets, without error; the encrypted one gives `Encrypted`. The
// only Formulas that cannot be translated are those spec §5.2 sends to
// `None`: other Workbooks and a deleted Sheet (`formula-names.xls`), the
// first Cells of data tables (`array-formulas.xls`).
#[test]
fn every_xls_fixture_reads_to_the_end() {
    let (count, shown) = read_every_fixture("xls");
    assert!(count >= 30, "{count}");
    assert_eq!(
        shown,
        [
            // The data tables in G3, G10 and G14.
            "array-formulas.xls arrays 13 6",
            "array-formulas.xls arrays 2 6",
            "array-formulas.xls arrays 9 6",
            // Another Workbook (#174).
            "external-links-resaved.xls Probes 0 0",
            "external-links-resaved.xls Probes 0 1",
            "external-links-resaved.xls Probes 0 2",
            // ext-cell, ext-area, ext-name, gone-cell, gone-area.
            "formula-names.xls names 24 2",
            "formula-names.xls names 25 2",
            "formula-names.xls names 26 2",
            "formula-names.xls names 27 2",
            "formula-names.xls names 28 2",
        ]
    );
}

/// Column C of a row of `immediate-calls`: the text typed (column A), whether
/// it has a Formula, the text read and the Value.
type Call = (String, bool, Option<String>, Value<'static>);

#[expect(
    clippy::unwrap_used,
    reason = "a test helper: a failure is a failing test"
)]
fn immediate_calls(name: &str) -> Vec<Call> {
    let mut reader = open_path(fixture(name), ReadOptions::default()).unwrap();
    reader.select_sheet("calls").unwrap();
    let rows: Vec<cellstream::Row> = reader.rows().collect::<cellstream::Result<_>>().unwrap();
    rows.iter()
        .map(|row| {
            let mut cells = row.cells();
            let typed = match cells.next().unwrap().1.value() {
                Value::String(text) => text.to_owned(),
                value => panic!("{name}: {value:?} in column A"),
            };
            let (_, call) = cells.find(|(column, _)| *column == 2).unwrap();
            let value = match call.value() {
                Value::Number(number) => Value::Number(number),
                Value::Error(error) => Value::Error(error),
                value => panic!("{name}: {value:?} in column C"),
            };
            let formula = call.formula().map(str::to_owned);
            (typed, call.has_formula(), formula, value)
        })
        .collect()
}

// Spec §5.2, §9.1 (#203, #790, #792 10.9 R15): the immediate calls, `LET` and
// `LAMBDA` that Excel accepts, typed into it and saved as xlsx, xls and ods;
// then the xlsx of cellstream with 99 as every Cached Result, which Excel
// recalculates (README of the fixtures).
#[test]
fn immediate_calls_as_excel_saves_them() {
    let typed = immediate_calls("immediate-calls.xlsx");
    assert_eq!(typed.len(), 31);
    // `='S1'!g(1)` is saved `[0]!g(1)`, and an `@` of a Formula that does not
    // spill is not saved.
    let expected: Vec<String> = typed
        .iter()
        .map(|(text, ..)| {
            text.replace("='S1'!g(1)", "=g(1)")
                .replace("=@LAMBDA", "=LAMBDA")
        })
        .collect();
    for name in [
        "immediate-calls.xlsx",
        "immediate-calls-written.xlsx",
        "immediate-calls-resaved.xlsx",
    ] {
        let formulas: Vec<_> = immediate_calls(name)
            .into_iter()
            .map(|call| call.2.unwrap())
            .collect();
        assert_eq!(formulas, expected, "{name}");
    }

    let written = immediate_calls("immediate-calls-written.xlsx");
    assert!(written.iter().all(|call| call.3 == Value::Number(99.0)));
    // The copy of cellstream has no name `g`: rows 9 and 17 give `#NAME?`.
    let resaved = immediate_calls("immediate-calls-resaved.xlsx");
    for (row, (before, after)) in (1..).zip(typed.iter().zip(&resaved)) {
        let value = if row == 9 || row == 17 {
            Value::Error(ErrorValue::from_code("#NAME?"))
        } else {
            before.3.clone()
        };
        assert_eq!(after.3, value, "row {row}");
    }

    // In xls Excel keeps the text of a call of a reference (#818) and loses
    // every other: `=#VALUE!`.
    for (row, (call, text)) in (1..).zip(
        immediate_calls("immediate-calls.xls")
            .into_iter()
            .zip(&expected),
    ) {
        let reference = [5, 10, 11, 12, 13, 14, 15, 16, 18, 19].contains(&row);
        let formula = if reference { text.as_str() } else { "=#VALUE!" };
        assert_eq!(
            (call.1, call.2.as_deref()),
            (true, Some(formula)),
            "row {row}"
        );
    }

    // In ods it keeps only the `LET` and `LAMBDA` with no call of a
    // parameter; `='S1'!g(1)` names the file itself (row 17).
    for (row, call) in (1..).zip(immediate_calls("immediate-calls.ods")) {
        let kept = [27, 29, 30, 31].contains(&row);
        let formula = kept.then(|| call.0.clone());
        assert_eq!((call.1, call.2), (kept || row == 17, formula), "row {row}");
    }
}

// Spec §5.2 (#616): the optional parameters of `LAMBDA`, typed into Excel and
// saved as xlsx, xls and ods, and the xlsx of cellstream (README of the
// fixtures). In xls Excel loses every one, in ods it keeps only `MAP`;
// LibreOffice writes them all, with `_xlfn.lambda` and `_xlop.` (#799).
#[test]
fn optional_parameters_as_excel_saves_them() {
    for (name, kept) in [
        ("optional-parameters.xlsx", 1..=6),
        ("optional-parameters-written.xlsx", 1..=6),
        ("optional-parameters.ods", 5..=5),
        // The immediate calls of the other rows read as `None` in ods (§9.3).
        ("../libreoffice/optional-parameters.ods", 4..=5),
    ] {
        let calls = immediate_calls(name);
        assert_eq!(calls.len(), 6, "{name}");
        for (row, call) in (1..).zip(calls) {
            let formula = kept.contains(&row).then_some(call.0);
            assert_eq!(call.2, formula, "{name} row {row}");
        }
    }
    for call in immediate_calls("optional-parameters.xls") {
        assert_eq!(call.2.as_deref(), Some("=#VALUE!"), "{}", call.0);
    }
}

// Spec §5.2 (#799): the ods that LibreOffice converts from the typed spill
// probes reads each `#` as the xlsx, while Excel shows `#NAME?` in every one
// of its Formulas (`generation-log-libreoffice-reopen.json`).
#[test]
fn libreoffice_spills_read_where_excel_shows_no_name() {
    let log = std::fs::read_to_string(fixture("generation-log-libreoffice-reopen.json")).unwrap();
    let log: serde_json::Value = serde_json::from_str(log.trim_start_matches('\u{feff}')).unwrap();
    let shown = log["spillProbesTyped"].as_object().unwrap();
    assert_eq!(shown.len(), 8);
    let mut reader = open_path(
        fixture("../libreoffice/spill-probes-typed.ods"),
        ReadOptions::default(),
    )
    .unwrap();
    reader.select_sheet(0).unwrap();
    let rows: Vec<cellstream::Row> = reader.rows().collect::<cellstream::Result<_>>().unwrap();
    for (row, (address, excel)) in rows.iter().zip(shown) {
        let excel = excel.as_str().unwrap();
        assert!(excel.ends_with("Text '#NOME?'"), "{address}: {excel}");
        assert!(excel.contains("_xlfn.anchorarray("), "{address}: {excel}");
        let formula = row.get(1).unwrap().formula().unwrap();
        // LibreOffice turns `D1:E1#` into a spill of `D1:E1`, which no `#`
        // writes: the call stays.
        if address == "B2" {
            assert_eq!(formula, "=SUM(_xlfn.anchorarray(D1:E1))");
        } else {
            assert!(formula.contains("E1#"), "{address}: {formula}");
            assert!(!formula.contains("_xlfn"), "{address}: {formula}");
        }
    }
}

// Spec §9.1: every xlsx fixture saved by Excel desktop reads to the end,
// all its Sheets, without error; the encrypted one gives `Encrypted`. The
// only Formulas that cannot be translated are those spec §5.2 sends to
// `None`: the data tables (`t="dataTable"`) and the 65 nested functions
// beyond the cap of 64 levels.
#[test]
fn every_xlsx_fixture_reads_to_the_end() {
    let (count, shown) = read_every_fixture("xlsx");
    assert!(count >= 30, "{count}");
    assert_eq!(
        shown,
        [
            // The data table in H2 of the Editing fixtures (#889).
            "arr-left.xlsx arrays 1 7",
            "arr-removed.xlsx arrays 1 7",
            // The data tables in G3, G10 and G14.
            "array-formulas.xlsx arrays 13 6",
            "array-formulas.xlsx arrays 2 6",
            "array-formulas.xlsx arrays 9 6",
            // The data table in H2 of the Editing fixtures (#889).
            "arrays-classic.xlsx arrays 1 7",
            "arrays-dynamic.xlsx arrays 1 7",
            "arrays.xlsx arrays 1 7",
            "excel-13-formula-65-levels.xlsx Formula 0 1",
            // Another Workbook (#174, #889).
            "external-full.xlsx external 0 0",
            "external-links-cache.xlsx Probes 0 0",
            "external-links-cache.xlsx Probes 0 1",
            "external-links-cache.xlsx Probes 0 2",
            "external-links-resaved.xlsx Probes 0 0",
            "external-links-resaved.xlsx Probes 0 1",
            "external-links-resaved.xlsx Probes 0 2",
            "external-links.xlsx Probes 0 0",
            "external-links.xlsx Probes 0 1",
            "external-links.xlsx Probes 0 2",
            "external-novalue.xlsx external 0 0",
            "external.xlsx external 0 0",
            // The data tables that move with their rows and columns (#889).
            "move-blocks-excel.xlsx table 3 6",
            "move-blocks-excel.xlsx two 2 6",
            "move-blocks.xlsx gone table 2 5",
            "move-blocks.xlsx table 2 5",
            "move-blocks.xlsx two 2 5",
        ]
    );
}

// Spec §9.2: `excel-rgdb-overflow.xls`, whose first row holds 65,613 bytes
// of Cells, so that Excel writes 0 in the `rgdb` of its DBCell (README of
// the fixtures): the reader does not use the DBCell, and the rows read as
// written, the String Cached Result of 32,767 `€` across its Continue
// records.
#[test]
fn a_row_past_the_rgdb_of_excel_reads() {
    let mut reader = open_path(fixture("excel-rgdb-overflow.xls"), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut rows = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells() {
            rows.push((
                row.index(),
                column,
                format!("{:?}", cell.value()),
                cell.formula().map(Cow::into_owned),
            ));
        }
    }
    let euros = "€".repeat(32_767);
    let shown = |value: Value<'_>| format!("{value:?}");
    assert_eq!(
        rows,
        [
            (
                0,
                0,
                shown(Value::String(&euros)),
                Some("=REPT(\"€\",32767)".to_owned())
            ),
            (1, 0, shown(Value::Number(1.0)), None),
            (2, 0, shown(Value::Number(2.0)), None),
        ]
    );
}

// Spec §6, §9.0 (#738 9.2, #172): every Sheet of the file with its kind, in
// the order of the tabs; one that is not a worksheet selects with no rows,
// no widths and no merged Cells. Excel saves the Excel 4 macro sheet of an
// xlsx as a worksheet, so the macro sheet is in the xlsm; in xls the dialog
// sheet has `dt` 0 like a worksheet (tests/files/excel/README.md, "Ordine e
// tipo delle schede").
#[test]
fn sheets_have_their_kind_in_the_order_of_the_tabs() {
    use cellstream::SheetKind::{Chartsheet, DialogSheet, MacroSheet, Worksheet};
    for (file, macro4) in [
        ("sheet-kinds.xlsx", Worksheet),
        ("sheet-kinds.xlsm", MacroSheet),
        ("sheet-kinds.xls", MacroSheet),
    ] {
        let mut reader = open_path(fixture(file), ReadOptions::default()).unwrap();
        let sheets: Vec<_> = reader
            .sheets()
            .unwrap()
            .iter()
            .map(|sheet| (sheet.name().to_owned(), sheet.kind()))
            .collect();
        assert_eq!(
            sheets,
            [
                ("work1".to_owned(), Worksheet),
                ("chart".to_owned(), Chartsheet),
                ("dialog".to_owned(), DialogSheet),
                ("macro4".to_owned(), macro4),
                ("work2".to_owned(), Worksheet),
            ],
            "{file}"
        );
        for (index, (name, kind)) in sheets.iter().enumerate() {
            assert_eq!(reader.select_sheet(index).unwrap(), index, "{file} {name}");
            let rows = reader.rows().count();
            if *kind == Worksheet {
                assert!(rows > 0, "{file} {name}");
            } else {
                assert_eq!(rows, 0, "{file} {name}");
                let widths = reader.column_widths().unwrap();
                assert_eq!(widths.iter().count(), 0, "{file} {name}");
                assert!(reader.merged_ranges().unwrap().is_empty(), "{file} {name}");
            }
        }
    }
}
