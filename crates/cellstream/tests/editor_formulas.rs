//! Formulas and shared Formulas changed with the Editor (spec §5.2, §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::{Cursor, Read};

use cellstream::{
    ArrayKind, CellInput, Date, EditOptions, Editor, ErrorKind, ErrorValue, Format,
    FormulaErrorReason, ReadOptions, Reader, Row, SaveOptions, Style, Value, WriteOptions, Writer,
};

use crate::editor::files::fixture;
use crate::editor::{changed_part, with_part};

/// An xlsx with the Sheets `Data`, whose A1 to D1 are 1 to 4, and `Other`.
fn numbers() -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let cells = (0..4_u16).map(|c| (c, CellInput::new(f64::from(c) + 1.0)));
    writer.add_row(0, cells, None).unwrap();
    writer.start_sheet("Other", &[]).unwrap();
    writer.finish().unwrap()
}

fn open(file: Vec<u8>) -> Editor<Cursor<Vec<u8>>> {
    Editor::open(Cursor::new(file), EditOptions::default()).unwrap()
}

fn save(editor: Editor<Cursor<Vec<u8>>>) -> Vec<u8> {
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

/// The rows of the first Sheet of `file`.
fn rows(file: Vec<u8>) -> Vec<Row> {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut rows = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        rows.push(row.to_row());
    }
    rows
}

/// The Formula and the Value of every Cell of `row`.
fn cells(row: &Row) -> Vec<(Option<&str>, Value<'_>)> {
    row.cells()
        .map(|(_, cell)| (cell.formula(), cell.value()))
        .collect()
}

// Spec §5.2, §9.6: a new Formula takes its text and, if given, its Cached
// Result, in a Cell that is there or not.
#[test]
fn a_new_formula_is_written_with_its_cached_result() {
    let date = Date::new(2026, 12, 29).unwrap();
    let mut editor = open(numbers());
    let formulas = [
        (0, "=sum(B1:D1)", Value::Number(9.0)),
        (1, "=A2&\"\"", Value::String("")),
        (2, "=IFERROR(A1,\"<_x0041_>\")", Value::String("a & <b>")),
        (3, "=A1>0", Value::Bool(true)),
        (4, "=NA()", Value::Error(ErrorValue::Na)),
        (5, "=TODAY()", Value::Date(date)),
        (6, "=Other!A1+'Other'!B1+DATA!A1", Value::Empty),
    ];
    for (column, formula, value) in &formulas {
        editor
            .set_cell(
                0,
                *column,
                CellInput::new(value.clone()).with_formula(formula),
            )
            .unwrap();
    }
    editor
        .set_cell(
            2,
            0,
            CellInput::new(Value::Empty).with_formula("=LET(x,1,x)"),
        )
        .unwrap();
    let rows = rows(save(editor));
    assert_eq!(
        cells(&rows[0]),
        [
            (Some("=SUM(B1:D1)"), Value::Number(9.0)),
            (Some("=A2&\"\""), Value::String("")),
            (Some("=IFERROR(A1,\"<_x0041_>\")"), Value::String("a & <b>")),
            (Some("=A1>0"), Value::Bool(true)),
            (Some("=NA()"), Value::Error(ErrorValue::Na)),
            (Some("=TODAY()"), Value::Date(date)),
            (Some("=Other!A1+'Other'!B1+DATA!A1"), Value::Empty),
        ]
    );
    assert_eq!(cells(&rows[1]), [(Some("=LET(x,1,x)"), Value::Empty)]);
}

// Spec §9.6: what depends on the given value fails at once, also a Sheet
// that the Workbook does not have.
#[test]
fn a_formula_that_cannot_be_written_fails_at_once() {
    let mut editor = open(numbers());
    for (formula, reason) in [
        ("=SUM(", FormulaErrorReason::Syntax),
        ("=A1+Missing!A1", FormulaErrorReason::MissingSheet),
        ("=Data:Missing!A1", FormulaErrorReason::MissingSheet),
    ] {
        let cell = CellInput::new(Value::Empty).with_formula(formula);
        let error = editor.set_cell(3, 1, cell).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{formula}");
        assert_eq!(error.formula().unwrap().reason(), reason, "{formula}");
        assert_eq!(error.location().sheet(), Some("Data"));
        assert_eq!(error.location().row(), Some(3));
        assert_eq!(error.location().column(), Some(1));
    }
    // Nothing was changed.
    assert_eq!(rows(save(editor)).len(), 1);
}

/// The text of the part `name` of `file`, none if it has no such part.
fn part(file: &[u8], name: &str) -> Option<String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut text = String::new();
    zip.by_name(name).ok()?.read_to_string(&mut text).unwrap();
    Some(text)
}

fn editing(name: &str) -> Vec<u8> {
    std::fs::read(fixture("editing").join(name)).unwrap()
}

/// The Formulas with a Cached Result in any Sheet of `file`.
fn cached(file: &[u8]) -> Vec<String> {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    let mut found = Vec::new();
    for sheet in 0..reader.sheets().unwrap().len() {
        reader.select_sheet(sheet).unwrap();
        while let Some(row) = reader.next_row().unwrap() {
            let row = row.to_row();
            found.extend(row.cells().filter_map(|(_, cell)| {
                let formula = cell.formula()?;
                (cell.value() != Value::Empty).then(|| formula.to_owned())
            }));
        }
    }
    found
}

/// Spec §9.6: the Workbook computes again when it opens, in automatic mode,
/// and has no calculation chain.
fn recalculates(file: &[u8]) {
    let workbook = part(file, "xl/workbook.xml").unwrap();
    assert!(workbook.contains("fullCalcOnLoad=\"1\""), "{workbook}");
    assert!(!workbook.contains("calcMode"), "{workbook}");
    assert_eq!(part(file, "xl/calcChain.xml"), None);
    for name in ["[Content_Types].xml", "xl/_rels/workbook.xml.rels"] {
        let text = part(file, name).unwrap();
        assert!(!text.contains("calcChain"), "{text}");
    }
}

/// An xlsx with a Formula with a Cached Result in each of the Sheets `Data`
/// and `Other`, and a third Sheet without one.
fn cached_results() -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    for (name, formula) in [("Data", "=1+1"), ("Other", "=Data!A1")] {
        writer.start_sheet(name, &[]).unwrap();
        let cells = [
            (0, CellInput::new(1.0)),
            (1, CellInput::new("two").with_formula(formula)),
        ];
        writer.add_row(0, cells, None).unwrap();
    }
    writer.start_sheet("Plain", &[]).unwrap();
    writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    writer.finish().unwrap()
}

// Spec §9.6: a changed Value takes the Cached Results of every Sheet away.
#[test]
fn a_changed_value_takes_every_cached_result_away() {
    let file = cached_results();
    assert_eq!(cached(&file).len(), 2);
    let mut editor = open(file.clone());
    editor.set_cell(0, 0, CellInput::new(5.0)).unwrap();
    let saved = save(editor);
    assert_eq!(cached(&saved), Vec::<String>::new());
    assert_eq!(formulas(saved.clone())[0][1].as_deref(), Some("=1+1"));
    recalculates(&saved);
    // A Sheet without Formulas is not touched.
    let plain = "xl/worksheets/sheet3.xml";
    assert_eq!(part(&saved, plain), part(&file, plain));
}

// Spec §9.6: so does an added row; one with the only Formula of the Workbook
// makes it compute too.
#[test]
fn an_added_row_takes_every_cached_result_away() {
    let mut editor = open(cached_results());
    editor.select_sheet(2).unwrap();
    editor.append_row([(0, CellInput::new(5.0))]).unwrap();
    let saved = save(editor);
    assert_eq!(cached(&saved), Vec::<String>::new());
    recalculates(&saved);
    let mut editor = open(numbers());
    let cell = CellInput::new(3.0).with_formula("=1+2");
    editor.append_row([(0, cell)]).unwrap();
    let saved = save(editor);
    assert_eq!(cached(&saved), ["=1+2"]);
    recalculates(&saved);
}

// Spec §9.6: a new Formula keeps the Cached Result given with it.
#[test]
fn a_new_formula_keeps_its_cached_result_and_the_old_ones_go() {
    let mut editor = open(cached_results());
    let cell = CellInput::new(3.0).with_formula("=1+2");
    editor.set_cell(5, 0, cell).unwrap();
    let saved = save(editor);
    assert_eq!(cached(&saved), ["=1+2"]);
    recalculates(&saved);
}

// Spec §9.6 (user decision, D17): the other Cells of an array or of a data
// table lose their results too, and `calcChain` goes.
#[test]
fn the_other_cells_of_an_array_lose_their_results() {
    let file = editing("arrays.xlsx");
    let mut editor = open(file);
    editor.set_cell(0, 0, CellInput::new(100.0)).unwrap();
    let saved = save(editor);
    recalculates(&saved);
    let sheet = part(&saved, "xl/worksheets/sheet1.xml").unwrap();
    for at in ["C2", "C3", "E2", "E3", "H3", "H4"] {
        let empty = format!("<c r=\"{at}\"></c>");
        assert!(sheet.contains(&empty), "{at}: {sheet}");
    }
    // Dynamic arrays keep the metadata of their Formula.
    assert!(
        sheet.contains("<c r=\"E1\" cm=\"1\"><f t=\"array\""),
        "{sheet}"
    );
    // What has no Formula stays.
    assert!(sheet.contains("<c r=\"G2\"><v>20</v></c>"), "{sheet}");
}

// Spec §9.6: a change of Styles alone keeps the results and the Workbook part.
#[test]
fn a_style_keeps_the_cached_results() {
    let file = editing("arrays.xlsx");
    let mut editor = open(file.clone());
    let mut bold = Style::default();
    bold.font.bold = Some(true);
    editor.set_style("A1:H4".parse().unwrap(), &bold).unwrap();
    let saved = save(editor);
    assert_eq!(cached(&saved), cached(&file));
    for name in ["xl/workbook.xml", "xl/calcChain.xml"] {
        assert_eq!(part(&saved, name), part(&file, name));
    }
}

// Spec §9.6 (user decision, D17): without a Formula the Workbook part stays as
// it is, also in manual mode; the chain of one that goes goes too.
#[test]
fn a_workbook_without_formulas_keeps_its_workbook_part() {
    let manual = changed_part(numbers(), "xl/workbook.xml", |text| {
        text.replace("</workbook>", "<calcPr calcMode=\"manual\"/></workbook>")
    });
    let only_one = editing("table-totals.xlsx");
    for (file, row, column) in [(numbers(), 0, 0), (manual, 0, 0), (only_one, 2, 1)] {
        let mut editor = open(file.clone());
        editor.set_cell(row, column, CellInput::new(9.0)).unwrap();
        let saved = save(editor);
        let name = "xl/workbook.xml";
        assert_eq!(part(&saved, name), part(&file, name));
        assert_eq!(part(&saved, "xl/calcChain.xml"), None);
    }
}

// Spec §9.6 (user decision, D16): a Workbook in manual mode becomes automatic,
// which is the only mode that shows the right values.
#[test]
fn a_manual_calculation_becomes_automatic() {
    for name in ["manual.xlsx", "m3-auto.xlsx", "arrays.xlsx"] {
        let mut editor = open(editing(name));
        editor.set_cell(0, 0, CellInput::new(100.0)).unwrap();
        recalculates(&save(editor));
    }
}

// Spec §9.6: `calcPr` goes where [ECMA-376-1] has it, also with a prefix.
#[test]
fn a_missing_calc_pr_is_added_in_its_place() {
    let file = changed_part(cached_results(), "xl/workbook.xml", |text| {
        let text = text.replace("</workbook>", "<oleSize ref=\"A1\"/></workbook>");
        text.replace("</", "</x:")
            .replace('<', "<x:")
            .replace("<x:/x:", "</x:")
            .replace("<x:?", "<?")
            .replace("xmlns=", "xmlns:x=")
    });
    let mut editor = open(file);
    editor.set_cell(0, 0, CellInput::new(5.0)).unwrap();
    let saved = save(editor);
    let workbook = part(&saved, "xl/workbook.xml").unwrap();
    let added = "<x:calcPr fullCalcOnLoad=\"1\"/><x:oleSize ref=\"A1\"/>";
    assert!(workbook.contains(added), "{workbook}");
}

// Spec §9.1, §9.6: a new LET or LAMBDA takes the `calcFeatures` that the file
// does not have (12.3a, open question).
#[test]
fn a_new_let_adds_its_calculation_features() {
    let uri = "{B58B0392-4F1F-4190-BB64-5DF3571DCE5F}";
    let count =
        |file: &[u8], what: &str| part(file, "xl/workbook.xml").unwrap().matches(what).count();
    let one = "<x:feature name=\"microsoft.com:LET_WF\"/>";
    let some = format!(
        "<extLst><ext uri=\"{uri}\" xmlns:x=\"http://schemas.microsoft.com/office/spreadsheetml/\
         2018/calcfeatures\"><x:calcFeatures>{one}</x:calcFeatures></ext></extLst>"
    );
    let with = |extra: &str| {
        changed_part(numbers(), "xl/workbook.xml", |text| {
            text.replace("</workbook>", &format!("{extra}</workbook>"))
        })
    };
    let other = "<extLst><ext uri=\"{0}\"/></extLst>";
    for file in [
        numbers(),
        with(other),
        with("<extLst/>"),
        with(&some),
        editing("arrays.xlsx"),
    ] {
        let mut editor = open(file);
        let cell = CellInput::new(Value::Empty).with_formula("=LAMBDA(x,x)(1)");
        editor.set_cell(5, 0, cell).unwrap();
        let saved = save(editor);
        assert_eq!(count(&saved, uri), 1);
        assert_eq!(count(&saved, "\"microsoft.com:LET_WF\""), 1);
        assert_eq!(count(&saved, "\"microsoft.com:LAMBDA_WF\""), 1);
        assert_eq!(rows(saved).last().unwrap().index(), 5);
    }
    // A Formula without them adds nothing.
    let mut editor = open(numbers());
    let cell = CellInput::new(Value::Empty).with_formula("=1");
    editor.set_cell(5, 0, cell).unwrap();
    assert_eq!(count(&save(editor), "calcFeatures"), 0);
}

/// Sets in F6 of the Sheet `sheet` a dynamic array Formula alone in its
/// Cell, and returns the saved file, in which the Reader finds it.
fn with_dynamic(file: Vec<u8>, sheet: usize) -> Vec<u8> {
    let mut editor = open(file);
    editor.select_sheet(sheet).unwrap();
    let cell = CellInput::new(1.0).with_formula("=SORT(A1:A3)");
    let cell = cell.with_array_kind(ArrayKind::Dynamic);
    editor.set_cell(5, 5, cell).unwrap();
    let saved = save(editor);
    let mut reader = Reader::open(Cursor::new(&saved), ReadOptions::default()).unwrap();
    reader.select_sheet(sheet).unwrap();
    let mut found = None;
    while let Some(row) = reader.next_row().unwrap() {
        if row.index() == 5 {
            let cell = row.to_row().get(5).unwrap().to_owned();
            found = cell.array_kind().zip(cell.array_range());
            assert_eq!(cell.value(), Value::Number(1.0));
        }
    }
    assert_eq!(found, Some((ArrayKind::Dynamic, "F6".parse().unwrap())));
    saved
}

const METADATA: &str = "xl/metadata.xml";

// Spec §9.1, §9.6: a dynamic array takes a block of the Metadata part, that
// of the file if it has one.
#[test]
fn a_dynamic_array_reuses_the_metadata_of_the_file() {
    for name in ["editing/arrays.xlsx", "strict.xlsx"] {
        let file = std::fs::read(fixture(name)).unwrap();
        let before = part(&file, METADATA);
        assert!(before.is_some(), "{name}");
        assert_eq!(part(&with_dynamic(file, 0), METADATA), before, "{name}");
    }
}

// Spec §9.6: a file without the part receives it, with its relationship and
// content type, also in Strict; a classic array needs none.
#[test]
fn a_dynamic_array_adds_the_metadata_part() {
    for (file, strict) in [(numbers(), false), (editing("strict.xlsx"), true)] {
        assert_eq!(part(&file, METADATA), None);
        let saved = with_dynamic(file, 0);
        let count = |name: &str, what: &str| part(&saved, name).unwrap().matches(what).count();
        let types = "PartName=\"/xl/metadata.xml\" ContentType=\"application/vnd.\
                     openxmlformats-officedocument.spreadsheetml.sheetMetadata+xml\"";
        assert_eq!(count("[Content_Types].xml", types), 1);
        let kind = "/relationships/sheetMetadata\"";
        assert_eq!(count("xl/_rels/workbook.xml.rels", kind), 1);
        assert_eq!(count(METADATA, "purl") > 0, strict);
        // The next one finds it.
        let again = with_dynamic(saved.clone(), 0);
        assert_eq!(part(&again, METADATA), part(&saved, METADATA));
    }
    let mut editor = open(numbers());
    let cell = CellInput::new(1.0).with_formula("=1");
    let cell = cell.with_array_kind(ArrayKind::Classic);
    editor.set_cell(5, 5, cell).unwrap();
    assert_eq!(part(&save(editor), METADATA), None);
}

// Spec §9.6: a Metadata part for something else keeps it and takes a block,
// with any prefix and in the order of [ECMA-376-1] `CT_Metadata`.
#[test]
fn a_dynamic_array_is_added_to_the_metadata_of_other_kinds() {
    let rich = std::fs::read(fixture("rich-errors.xlsx")).unwrap();
    // Without its own dynamic arrays, as Excel writes a file with none.
    let bare = |keep_type: bool| {
        changed_part(rich.clone(), METADATA, |text| {
            let cut = |text: &str, from: &str, to: &str| {
                let start = text.find(from).unwrap();
                let end = start + text[start..].find(to).unwrap() + to.len();
                format!("{}{}", &text[..start], &text[end..])
            };
            let text = cut(text, "<futureMetadata name=\"XLDAPR\"", "</futureMetadata>");
            let text = cut(&text, "<cellMetadata", "</cellMetadata>");
            if keep_type {
                return text;
            }
            let text = cut(&text, "<metadataType name=\"XLDAPR\"", "/>");
            text.replace("metadataTypes count=\"2\"", "metadataTypes count=\"1\"")
                .replace("<rc t=\"2\"", "<rc t=\"1\"")
        })
    };
    let prefixed = changed_part(bare(false), METADATA, |text| {
        [
            "metadata",
            "futureMetadata",
            "valueMetadata",
            "bk",
            "rc",
            "extLst",
            "ext",
        ]
        .iter()
        .fold(text.to_owned(), |text, name| {
            text.replace(&format!("<{name} "), &format!("<x:{name} "))
                .replace(&format!("<{name}>"), &format!("<x:{name}>"))
                .replace(&format!("</{name}>"), &format!("</x:{name}>"))
        })
        .replace("<metadataType", "<x:metadataType")
        .replace("</metadataType", "</x:metadataType")
        .replace("xmlns=", "xmlns:x=")
    });
    for file in [bare(false), bare(true), prefixed] {
        let errors = cached_errors(&file);
        assert_eq!(errors.len(), 2);
        let saved = with_dynamic(file, 0);
        let text = part(&saved, METADATA).unwrap();
        assert_eq!(text.matches("\"XLDAPR\"").count(), 2, "{text}");
        // Excel refuses a file without the right number of types (12.3f).
        for list in [
            "metadataTypes count=\"2\"",
            "\"XLDAPR\" count=\"1\"",
            "cellMetadata count=\"1\"",
        ] {
            assert!(text.contains(list), "{list}: {text}");
        }
        let order = [
            "metadataTypes>",
            "futureMetadata>",
            "cellMetadata>",
            "valueMetadata>",
        ];
        let places = order.map(|name| text.rfind(name).unwrap());
        assert!(places.is_sorted(), "{text}");
        // The Rich Values that the Cells without Formula name stay theirs.
        assert_eq!(cached_errors(&saved), errors);
        assert_eq!(part(&with_dynamic(saved, 0), METADATA), Some(text));
    }
}

/// The Error Values of the Cells without a Formula in the first Sheet.
fn cached_errors(file: &[u8]) -> Vec<String> {
    let rows = rows(file.to_vec());
    let cells = rows.iter().flat_map(Row::cells);
    cells
        .filter(|(_, cell)| !cell.has_formula() && matches!(cell.value(), Value::Error(_)))
        .map(|(_, cell)| format!("{:?}", cell.value()))
        .collect()
}

// Spec §5.2, §9.6: what an array Formula cannot have fails at once.
#[test]
fn an_array_that_cannot_be_written_fails_at_once() {
    let range = |range: &str| range.parse().unwrap();
    let formula = || CellInput::new(1.0).with_formula("=1");
    let array = || formula().with_array_kind(ArrayKind::Dynamic);
    let mut editor = open(numbers());
    for (cell, kind) in [
        (
            CellInput::new(1.0).with_array_kind(ArrayKind::Classic),
            ErrorKind::Usage,
        ),
        (formula().with_array_range(range("B4")), ErrorKind::Usage),
        (
            array().with_array_range(range("A4:B4")),
            ErrorKind::InvalidValue,
        ),
        (
            array().with_array_range(range("B4:B1048577")),
            ErrorKind::LimitExceeded,
        ),
        (
            formula()
                .with_formula("=Missing!A1")
                .with_array_kind(ArrayKind::Classic),
            ErrorKind::InvalidValue,
        ),
    ] {
        let error = editor.set_cell(3, 1, cell).unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert_eq!(error.location().row(), Some(3));
        assert_eq!(error.location().column(), Some(1));
    }
    assert_eq!(rows(save(editor)).len(), 1);
}

/// An xlsx whose only Sheet has `rows` as its `<sheetData>`.
fn sheet(rows: &str) -> Vec<u8> {
    with_part("xl/worksheets/sheet1.xml", |_| {
        format!(
            "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
             <sheetData>{rows}</sheetData></worksheet>"
        )
    })
}

/// A shared Formula in A1:C2, with its master in A1, and another `si`.
fn shared() -> Vec<u8> {
    sheet(
        "<row r=\"1\">\
         <c r=\"A1\"><f t=\"shared\" ref=\"A1:C2\" si=\"0\">_xlfn.XLOOKUP(D1,$D$1,\"&lt;\")</f><v>1</v></c>\
         <c r=\"B1\"><f t=\"shared\" si=\"0\"/><v>2</v></c>\
         <c r=\"C1\" t=\"str\"><f t=\"shared\" si=\"0\" ca=\"1\"></f><v>x</v></c>\
         <c r=\"D1\"><f t=\"shared\" ref=\"D1:D2\" si=\"1\">A9</f></c></row>\
         <row r=\"2\"><c r=\"A2\"><f t=\"shared\" si=\"0\"/></c>\
         <c r=\"D2\"><f t=\"shared\" si=\"1\"/></c></row>",
    )
}

fn formulas(file: Vec<u8>) -> Vec<Vec<Option<String>>> {
    rows(file)
        .iter()
        .map(|row| {
            row.cells()
                .map(|(_, cell)| cell.formula().map(str::to_owned))
                .collect()
        })
        .collect()
}

// Spec §9.6: changing a Cell of a shared Formula, also its master, leaves the
// others right.
#[test]
fn the_others_of_a_shared_formula_keep_theirs() {
    let before = formulas(shared());
    assert_eq!(before[0][1].as_deref(), Some("=XLOOKUP(E1,$D$1,\"<\")"));
    for (row, column) in [(0, 0), (0, 1), (1, 0)] {
        let cell_of = |rows: &[Vec<Option<String>>]| {
            let mut rows = rows.to_vec();
            rows[row as usize][usize::from(column)] = None;
            rows
        };
        let mut editor = open(shared());
        editor.set_cell(row, column, CellInput::new(7.0)).unwrap();
        let after = formulas(save(editor));
        assert_eq!(after[row as usize][usize::from(column)], None);
        assert_eq!(cell_of(&after), cell_of(&before), "{row} {column}");
    }
    // A new Formula over the master.
    let mut editor = open(shared());
    let cell = CellInput::new(Value::Empty).with_formula("=1");
    editor.set_cell(0, 0, cell).unwrap();
    let after = formulas(save(editor));
    assert_eq!(after[0][0].as_deref(), Some("=1"));
    assert_eq!(after[0][1..], before[0][1..]);
    assert_eq!(after[1], before[1]);
    // Emptying it takes the Formula away.
    let mut editor = open(shared());
    editor.set_cell(0, 0, CellInput::new(Value::Empty)).unwrap();
    let after = rows(save(editor));
    assert_eq!(cells(&after[0])[0], (before[0][1].as_deref(), Value::Empty));
}

// Spec §9.6: what cannot be set right is refused, with the Cell and why.
#[test]
fn a_shared_formula_that_cannot_be_moved_is_refused() {
    for master in ["A1048576", "SUM("] {
        let file = sheet(&format!(
            "<row r=\"1\"><c r=\"A1\"><f t=\"shared\" ref=\"A1:A2\" si=\"0\">{master}</f></c></row>\
             <row r=\"2\"><c r=\"A2\"><f t=\"shared\" si=\"0\"/></c></row>"
        ));
        let mut editor = open(file);
        editor.set_cell(0, 0, CellInput::new(1.0)).unwrap();
        let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{master}");
        assert_eq!(error.location().sheet(), Some("Data"));
        assert_eq!(error.location().row(), Some(1));
        assert_eq!(error.location().column(), Some(0));
    }
}
