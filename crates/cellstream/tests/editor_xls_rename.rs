//! The Sheets that the Editor renames in an xls (spec §9.6; #889 12.8t), over
//! the fixtures that Excel saved before and after the same renames.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::{Cursor, Write};

use cellstream::{
    CellInput, DocumentProperties, EditOptions, Editor, ErrorKind, PropertyValue, SaveOptions,
    SheetOptions, Value,
};

use crate::editor::files::{files, fixture};
use crate::editor_xls_sheets::{Edited, edit, names, parts, read, save, stream, xls};
use crate::helpers::{open, place};

/// [MS-XLS] 2.3: the record types that say the name of a Sheet, and others
/// that the tests look at.
const BOF: u16 = 0x0809;
const EOF: u16 = 0x000A;
const CONTINUE: u16 = 0x003C;
const D_CON_REF: u16 = 0x0051;
const D_CON_NAME: u16 = 0x0052;
const BOUND_SHEET8: u16 = 0x0085;
const MSO_DRAWING: u16 = 0x00EC;
const H_LINK: u16 = 0x01B8;
const RECALC_ID: u16 = 0x01C1;
const SX_VIEW_LINK: u16 = 0x0858;
const D_CONN: u16 = 0x0876;

const RENAMES: [(&str, &str); 4] = [
    ("data", "Dati 2027"),
    ("end", "Fine"),
    ("pivots", "it's"),
    ("graph", "Graph 1"),
];

/// `rename-sheets.xls` with the names that Excel gave to its Sheets.
fn as_excel() -> Vec<u8> {
    save(read("rename-sheets"), |editor| {
        let mut renames = RENAMES.iter();
        renames.try_for_each(|&(old, new)| editor.rename_sheet(old, new))
    })
}

/// Every record of the Workbook of `file`, also inside the charts.
pub(crate) fn records(file: &[u8]) -> Vec<(u16, Vec<u8>)> {
    let bytes = stream(file, "Workbook");
    let (mut at, mut all) = (0, Vec::new());
    while let Some(head) = bytes.get(at..at + 4) {
        let len = usize::from(u16::from_le_bytes([head[2], head[3]]));
        let Some(data) = bytes.get(at + 4..at + 4 + len) else {
            break;
        };
        all.push((u16::from_le_bytes([head[0], head[1]]), data.to_vec()));
        at += 4 + len;
    }
    all
}

/// The data of the records of `kind` of `file`.
pub(crate) fn of(file: &[u8], kind: u16) -> Vec<Vec<u8>> {
    let records = records(file).into_iter();
    let found = records.filter(|record| record.0 == kind);
    found.map(|record| record.1).collect()
}

/// `file` with `records` as its Workbook. The positions of the `BoundSheet8`
/// ([MS-XLS] 2.4.28) follow the substreams; those of the row index do not, as
/// neither the Reader nor the Editor uses them.
pub(crate) fn with_records(file: &[u8], records: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let (mut stream, mut depth) = (Vec::new(), 0);
    let (mut bounds, mut starts) = (Vec::new(), Vec::new());
    for (kind, data) in records {
        match *kind {
            BOF => {
                if depth == 0 {
                    starts.push(u32::try_from(stream.len()).unwrap());
                }
                depth += 1;
            }
            EOF => depth -= 1,
            BOUND_SHEET8 => bounds.push(stream.len() + 4),
            _ => {}
        }
        stream.extend(kind.to_le_bytes());
        stream.extend(u16::try_from(data.len()).unwrap().to_le_bytes());
        stream.extend(data);
    }
    for (bound, start) in bounds.into_iter().zip(&starts[1..]) {
        stream[bound..bound + 4].copy_from_slice(&start.to_le_bytes());
    }
    let mut compound = cfb::CompoundFile::open(Cursor::new(file.to_vec())).unwrap();
    let mut workbook = compound.create_stream("Workbook").unwrap();
    workbook.write_all(&stream).unwrap();
    workbook.flush().unwrap();
    drop(workbook);
    compound.into_inner().into_inner()
}

/// How many times `bytes` has `text` in UTF-16.
fn count(bytes: &[u8], text: &str) -> usize {
    let text = wide(text);
    let windows = bytes.windows(text.len());
    windows.filter(|window| *window == text).count()
}

fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// The Formulas of the Sheet `sheet` of `file`, without the Cached Results.
pub(crate) fn formulas(file: &[u8], sheet: usize) -> Vec<String> {
    let mut reader = open(file.to_vec());
    reader.select_sheet(sheet).unwrap();
    let mut all = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        let formulas = row.cells().filter_map(|(_, cell)| cell.formula());
        all.extend(formulas.map(String::from));
    }
    all
}

pub(crate) fn cites(formula: &str) -> CellInput<'_> {
    CellInput::new(Value::Empty).with_formula(formula)
}

// Spec §9.6: every Formula cites the Sheet by its new name, and so do the
// sources of the pivot tables, the consolidation, the query table and the
// pivot chart, which have what Excel wrote.
#[test]
fn the_names_are_those_that_excel_gives() {
    let excel = read("rename-sheets-excel");
    let saved = as_excel();
    assert_eq!(names(&saved), names(&excel));
    for (sheet, name) in names(&excel).iter().enumerate() {
        if name != "Graph 1" {
            assert_eq!(formulas(&saved, sheet), formulas(&excel, sheet), "{name}");
        }
    }
    for kind in [D_CON_REF, D_CON_NAME] {
        assert_eq!(of(&saved, kind), of(&excel, kind), "{kind:#x}");
        assert!(of(&saved, kind).len() > 1, "{kind:#x}");
    }
    // The end: before it Excel says also when the text was imported.
    let end = |file: &[u8]| {
        let data = of(file, D_CONN).remove(0);
        data[data.len() - 24..].to_vec()
    };
    assert_eq!(end(&saved), end(&excel));
    // With the name of the file, which stays.
    let link = of(&saved, SX_VIEW_LINK).remove(0);
    let text = "[rename-sheets.xls]it's!pivot";
    assert_eq!(usize::from(link[6]), text.len());
    let chars = if link[7] == 1 {
        wide(text)
    } else {
        text.into()
    };
    assert_eq!(link[8..], chars);
    assert_eq!(parts(&saved), parts(&excel));
}

/// How many links of `file` have `place`: those of the Cells ([MS-XLS]
/// 2.4.140), those of the shapes and those listed in the Document Properties.
fn links(file: &[u8], place: &str) -> [usize; 3] {
    let all = |kind| of(file, kind).concat();
    let properties = stream(file, "\u{5}DocumentSummaryInformation");
    [&all(H_LINK), &all(MSO_DRAWING), &properties].map(|bytes| count(bytes, place))
}

// Spec §9.6: the links to a place of the Workbook change too, where Excel
// leaves them at the old name; not those of another file.
#[test]
fn the_links_follow_the_sheet() {
    let (file, saved) = (read("rename-sheets"), as_excel());
    // Of `other.xls` and of a web page, and the text that a Cell shows.
    assert_eq!(links(&file, "data!A1\0"), [4, 1, 4]);
    assert_eq!(links(&saved, "data!A1\0"), [3, 0, 2]);
    // One was `'data'!A1`.
    assert_eq!(links(&file, "'data'!A1\0"), [1, 0, 1]);
    assert_eq!(links(&saved, "'data'!A1\0"), [0; 3]);
    assert_eq!(links(&saved, "'Dati 2027'!A1\0"), [2, 1, 3]);
    assert_eq!(links(&saved, "'Dati 2027'!own\0"), [1, 0, 1]);
    assert_eq!(links(&saved, "Fine!A1:B2\0"), [1, 0, 1]);
}

/// The place and the `dwHash` ([MS-OSHARED] 2.3.3.1.18) of each link of the
/// Document Properties of `file` that has no target.
fn hashes(file: &[u8]) -> Vec<(String, u32)> {
    let stream = stream(file, "\u{5}DocumentSummaryInformation");
    let dword = |at: usize| u32::from_le_bytes(stream[at..at + 4].try_into().unwrap());
    // Three `VT_I4` of `dwHash`, `dwApp` and `dwOfficeArt`, and that of
    // `dwInfo`, then the target: one NUL.
    let starts = (0..stream.len() - 48).step_by(4);
    let links = starts.filter(|&at| {
        (0..4).all(|number| dword(at + 8 * number) == 3)
            && (dword(at + 32), dword(at + 36), dword(at + 40)) == (31, 1, 0)
    });
    let mut found = Vec::new();
    for at in links {
        let len = 2 * dword(at + 48) as usize;
        let units = stream[at + 52..at + 50 + len].as_chunks::<2>().0.iter();
        let units: Vec<u16> = units.map(|&unit| u16::from_le_bytes(unit)).collect();
        found.push((String::from_utf16(&units).unwrap(), dword(at + 4)));
    }
    found
}

// The hash of the new places is as Excel computes it: a name that Excel gave
// comes back with the hash that Excel wrote.
#[test]
fn the_list_of_the_links_has_the_hashes_of_excel() {
    let file = read("rename-sheets");
    let excel = hashes(&file);
    assert_eq!(excel.len(), 5);
    for name in ["Zz", "Zzz 1"] {
        let saved = save(file.clone(), |editor| {
            editor.rename_sheet("data", name)?;
            editor.rename_sheet("end", "x")
        });
        assert!(hashes(&saved).iter().all(|link| !excel.contains(link)));
        let back = save(saved, |editor| {
            editor.rename_sheet(name, "data")?;
            editor.rename_sheet("x", "end")
        });
        let back = hashes(&back);
        assert_eq!(back.len(), excel.len());
        for (found, expected) in back.iter().zip(&excel) {
            // The apostrophes that no Sheet needs go.
            let same = expected.0.starts_with('\'') || found == expected;
            assert!(same, "{found:?} {expected:?}");
        }
    }
}

/// The lengths of the containers of the drawing `data` add up ([MS-ODRAW]
/// 2.2.1).
fn check_drawing(data: &[u8]) {
    let (mut at, mut open) = (0, Vec::new());
    while at < data.len() {
        let len = u32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap());
        let end = at + 8 + len as usize;
        assert!(end <= open.last().copied().unwrap_or(data.len()), "{at}");
        if data[at] & 0x0F == 0x0F {
            open.push(end);
            at += 8;
        } else {
            at = end;
        }
        while open.last() == Some(&at) {
            open.pop();
        }
    }
    assert!(open.is_empty(), "{open:?}");
}

/// The drawing of the Sheet `use` of `file`, of one or more records, and their
/// lengths.
fn drawing(file: &[u8]) -> (Vec<u8>, Vec<usize>) {
    let (mut substream, mut depth, mut last) = (0, 0, 0);
    let (mut data, mut lens) = (Vec::new(), Vec::new());
    for (kind, bytes) in records(file) {
        match kind {
            BOF => {
                substream += usize::from(depth == 0);
                depth += 1;
            }
            EOF => depth -= 1,
            _ => {}
        }
        if kind != CONTINUE {
            last = kind;
        }
        // After the Globals and `data`.
        if (substream, depth, last) == (3, 1, MSO_DRAWING) {
            data.extend(&bytes);
            lens.push(bytes.len());
        }
    }
    (data, lens)
}

#[test]
fn the_drawing_grows_with_the_link_of_a_shape() {
    let (before, old) = drawing(&read("rename-sheets"));
    check_drawing(&before);
    let (after, new) = drawing(&as_excel());
    check_drawing(&after);
    let grown = 2 * ("'Dati 2027'".len() - "data".len());
    assert_eq!(after.len(), before.len() + grown);
    // Only the record of that shape.
    let changed: Vec<_> = old.iter().zip(&new).filter(|(a, b)| a != b).collect();
    assert_eq!((old.len(), changed.len()), (new.len(), 1));
}

// [MS-XLS] 2.1.4: a drawing is in one record or in more, cut anywhere, also
// inside a length or a text.
#[test]
fn a_drawing_can_be_cut_anywhere() {
    let file = read("rename-sheets");
    let rename = |file: Vec<u8>, name: &str| {
        let saved = save(file, |editor| editor.rename_sheet("data", name));
        drawing(&saved).0
    };
    for name in ["Dati 2027", "d"] {
        let whole = rename(file.clone(), name);
        for size in [1, 3, 7, 250] {
            let mut cut = Vec::new();
            for (kind, data) in records(&file) {
                if kind == MSO_DRAWING {
                    let kinds = std::iter::once(kind).chain(std::iter::repeat(CONTINUE));
                    cut.extend(kinds.zip(data.chunks(size).map(<[u8]>::to_vec)));
                } else {
                    cut.push((kind, data));
                }
            }
            let cut = with_records(&file, &cut);
            assert!(rename(cut, name) == whole, "{name} {size}");
        }
    }
}

// Once a drawing has gone past a record, Excel writes the rest of it in
// `Continue` records also after an `Obj`, a `TxO` with its text and a chart.
#[test]
fn a_drawing_goes_on_after_its_objects() {
    let file = read("rename-sheets");
    // Whether each substream open has had an `MsoDrawing`.
    let mut open = Vec::new();
    let long = records(&file).into_iter().map(|(kind, data)| match kind {
        BOF => {
            open.push(false);
            (kind, data)
        }
        EOF => {
            open.pop();
            (kind, data)
        }
        MSO_DRAWING if std::mem::replace(open.last_mut().unwrap(), true) => (CONTINUE, data),
        _ => (kind, data),
    });
    let long: Vec<_> = long.collect();
    assert_ne!(long, records(&file));
    let rename = |file: Vec<u8>| {
        let saved = save(file, |editor| editor.rename_sheet("data", "Dati 2027"));
        let data = records(&saved).into_iter().map(|record| record.1);
        data.collect::<Vec<_>>()
    };
    let saved = rename(with_records(&file, &long));
    assert_eq!(saved, rename(file));
}

// [MS-XLS] 2.1.4: a record of a drawing that grows past the 8,224 bytes goes
// on in a Continue.
#[test]
fn a_drawing_past_a_record_goes_on() {
    let file = read("rename-sheets");
    let (_, lens) = drawing(&file);
    let (_, new) = drawing(&as_excel());
    let linked = lens.iter().zip(&new).position(|(a, b)| a != b).unwrap();
    let more = 8224 - lens[linked];

    let mut long = records(&file);
    let mut drawings = long.iter_mut().filter(|record| record.0 == MSO_DRAWING);
    // After that of `data`.
    let first = &mut drawings.nth(1).unwrap().1;
    // An atom of its own after the header of the drawing (2.2.1, 2.2.49), if
    // the link is in the first record, else before the header of its shape.
    let mut atom = vec![0, 0, 0x99, 0xF1];
    atom.extend(u32::try_from(more - 8).unwrap().to_le_bytes());
    atom.resize(more, 7);
    let grow = |data: &mut Vec<u8>, header: usize| {
        let at = header + 4..header + 8;
        let len = u32::from_le_bytes(data[at.clone()].try_into().unwrap());
        let len = len + u32::try_from(more).unwrap();
        data[at].copy_from_slice(&len.to_le_bytes());
    };
    grow(first, 0);
    if linked == 0 {
        first.splice(24..24, atom);
    } else {
        grow(first, 24);
        let data = &mut drawings.nth(linked - 1).unwrap().1;
        data.splice(0..0, atom);
    }
    let long = with_records(&file, &long);
    let (data, lens) = drawing(&long);
    check_drawing(&data);
    assert_eq!(lens[linked], 8224);

    let saved = save(long, |editor| editor.rename_sheet("data", "Dati 2027"));
    let (data, lens) = drawing(&saved);
    check_drawing(&data);
    assert_eq!(lens[linked..linked + 2], [8224, 14]);
    assert_eq!(count(&data, "'Dati 2027'!A1\0"), 1);
}

// Spec §9.6: as after every change, the program recalculates; the name that a
// Sheet has already is no change.
#[test]
fn a_new_name_asks_for_a_recalculation() {
    let file = read("excel-12-formulas");
    let saved = save(file.clone(), |editor| editor.rename_sheet(0, "New name"));
    assert_eq!(names(&saved)[0], "New name");
    assert_eq!(of(&saved, RECALC_ID)[0][4..], [0; 4]);
    let same = save(file.clone(), |editor| {
        let old = editor.sheets()[0].name().to_owned();
        editor.rename_sheet(0, &old)
    });
    assert_eq!(stream(&same, "Workbook"), stream(&file, "Workbook"));
}

// Spec §9.6: a Formula given before follows the Sheet that it cited then,
// also when another one takes that name; so do those of the added rows.
#[test]
fn the_formulas_given_before_follow_their_sheet() {
    let saved = save(xls(&["A", "B", "Use"]), |editor| {
        editor.select_sheet("Use")?;
        editor.set_cell(0, 0, cites("=A!A1"))?;
        editor.append_row([(0, cites("=SUM(A:B!A1)&\"A!A1\""))])?;
        editor.rename_sheet("A", "C c")?;
        editor.set_cell(0, 1, cites("='C c'!A1"))?;
        editor.append_row([(0, cites("='C c'!A2+B!A2"))])?;
        // The two exchange their names.
        editor.rename_sheet("B", "A")?;
        editor.rename_sheet("C c", "B")?;
        editor.set_cell(0, 2, cites("=A!A1"))?;
        editor.append_row([(0, cites("=A!A3+B!A3"))])
    });
    assert_eq!(names(&saved)[..2], ["B", "A"]);
    let expected = [
        "=B!A1",
        "=B!A1",
        "=A!A1",
        "=SUM(B:A!A1)&\"A!A1\"",
        "=B!A2+A!A2",
        "=A!A3+B!A3",
    ];
    assert_eq!(formulas(&saved, 2), expected);
    // Once more, now that the file has the links.
    let saved = save(saved, |editor| {
        editor.select_sheet("Use")?;
        editor.set_cell(0, 0, cites("=A!A9"))?;
        editor.rename_sheet("A", "D")?;
        editor.set_cell(0, 1, cites("=D!A9"))
    });
    assert_eq!(formulas(&saved, 2)[..3], ["=D!A9", "=D!A9", "=D!A1"]);
}

// A Formula that is refused cites a Sheet that a later name can be.
#[test]
fn a_refused_formula_leaves_no_citation() {
    let saved = save(xls(&["A", "Use"]), |editor| {
        editor.select_sheet("Use")?;
        let error = editor.set_cell(0, 0, cites("=Ghost!A1")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        editor.set_cell(0, 0, cites("=A!A1"))?;
        editor.rename_sheet("A", "Ghost")?;
        editor.set_cell(0, 1, cites("=Ghost!A1"))
    });
    assert_eq!(formulas(&saved, 1), ["=Ghost!A1", "=Ghost!A1"]);
}

// Spec §9.6: also a Sheet that this Editor added; and the old name is free. The
// titles move to UTF-8 for a name that their code page does not have.
#[test]
fn a_new_sheet_takes_another_name() {
    let saved = save(read("rename-sheets"), |editor| {
        let new = editor.add_sheet("New", SheetOptions::default())?;
        editor.set_cell(0, 0, cites("=New!B1+data!B2"))?;
        editor.rename_sheet("New", "日本 €")?;
        editor.rename_sheet("data", "New")?;
        assert_eq!(editor.sheets()[new].name(), "日本 €");
        // It is still the current one.
        editor.append_row([(0, cites("='日本 €'!B1+New!B2"))])?;
        editor.add_sheet("data", SheetOptions::default()).map(drop)
    });
    let expected = ["New", "use", "end", "pivots", "graph", "日本 €", "data"];
    let mut found = names(&saved);
    found.sort_unstable();
    let mut sorted = expected;
    sorted.sort_unstable();
    assert_eq!(found, sorted);
    let sheet = names(&saved).iter().position(|name| name == "日本 €");
    let formula = "='日本 €'!B1+New!B2";
    assert_eq!(formulas(&saved, sheet.unwrap()), [formula, formula]);

    let (titles, kinds) = parts(&saved);
    let (old, old_kinds) = parts(&read("rename-sheets"));
    assert_eq!(titles.len(), old.len() + 2);
    assert_eq!(kinds[0].1, old_kinds[0].1 + 2);
    assert_eq!(titles[0], "New");
    let worksheets = kinds[0].1 as usize;
    assert_eq!(titles[worksheets - 2..worksheets], ["日本 €", "data"]);
    assert!(titles.contains(&"New!Area_stampa".to_owned()));
}

// Spec §9.6: the Document Properties change with the names of the Sheets.
#[test]
fn the_properties_change_with_the_name() {
    let saved = save(read("rename-sheets"), |editor| {
        editor.clear_properties()?;
        let mut properties = DocumentProperties::default();
        properties.company = Some("Ω".into());
        properties.custom = vec![("Name".into(), PropertyValue::Bool(true))];
        editor.set_properties(properties)?;
        editor.rename_sheet("graph", "Grafico Ω")?;
        editor.rename_sheet("data", "x")
    });
    let mut reader = open(saved.clone());
    let properties = reader.properties().unwrap();
    assert_eq!(properties.company.as_deref(), Some("Ω"));
    assert_eq!(properties.custom.len(), 1);
    assert!(parts(&saved).0.contains(&"Grafico Ω".to_owned()));
    assert_eq!(links(&saved, "x!A1\0"), [2, 1, 3]);
}

#[test]
fn a_refused_name_changes_nothing() {
    let file = read("sheet-kinds");
    let before = names(&file);
    let mut editor = edit(file);
    let long = "x".repeat(32);
    for (name, kind) in [
        (before[1].to_uppercase().as_str(), ErrorKind::InvalidValue),
        ("a/b", ErrorKind::InvalidValue),
        ("", ErrorKind::InvalidValue),
        (long.as_str(), ErrorKind::LimitExceeded),
    ] {
        let error = editor.rename_sheet(0, name).unwrap_err();
        assert_eq!(error.kind(), kind, "{name}");
    }
    let error = editor.rename_sheet("none", "New").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    let found = editor.sheets().iter().map(cellstream::SheetInfo::name);
    assert_eq!(found.collect::<Vec<_>>(), before);
    // Only another case, and every kind of Sheet.
    let mut expected = vec![before[0].to_uppercase()];
    expected.extend((1..before.len()).map(|sheet| format!("n{sheet}")));
    for (sheet, name) in expected.iter().enumerate() {
        editor.rename_sheet(sheet, name).unwrap();
    }
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(names(&saved), expected);
}

// Spec §9.6: what seems to cite the Sheet and cannot be read is refused, with
// its place; what cites none that changes is copied.
#[test]
fn a_link_that_cannot_be_read_is_refused() {
    let file = read("rename-sheets");
    // The version of the Hyperlink Object of `F1`, [MS-OSHARED] 2.3.7.1, and
    // the length of the drawing of `use`, after that of `data`.
    for (kind, number, byte, at) in [
        (H_LINK, 0, 24, (Some("use"), Some(0), Some(5))),
        (MSO_DRAWING, 1, 7, (Some("use"), None, None)),
    ] {
        let mut records = records(&file);
        let mut of_kind = records.iter_mut().filter(|record| record.0 == kind);
        of_kind.nth(number).unwrap().1[byte] = 0x0E;
        let broken = with_records(&file, &records);

        let mut editor = edit(broken.clone());
        editor.rename_sheet("data", "New").unwrap();
        let error = editor.save(Vec::new(), SaveOptions::default());
        let error = error.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::EditRefused);
        assert_eq!(place(&error), at);

        let saved = save(broken.clone(), |editor| editor.rename_sheet("graph", "New"));
        assert_eq!(of(&saved, kind), of(&broken, kind));
    }
}

// Spec §9.6: a Sheet takes its own name back, and every record is as it was,
// in every xls that Excel saved.
#[test]
fn every_workbook_takes_its_names_back() {
    let mut compared = 0;
    for path in files(&fixture(""), &["xls"]) {
        let shown = path.display();
        let file = fs::read(&path).unwrap();
        let options = EditOptions::default();
        let Ok(editor) = Editor::open(Cursor::new(file.clone()), options) else {
            continue;
        };
        let old = editor.sheets()[0].name().to_owned();
        let rename = |file: Vec<u8>, names: &[&str]| {
            let mut editor = edit(file);
            for name in names {
                editor.rename_sheet(0, name).unwrap();
            }
            editor.save(Vec::new(), SaveOptions::default())
        };
        // Not those with a password, which are not saved.
        let Ok(once) = rename(file.clone(), &["Zz 9", &old]) else {
            continue;
        };
        let twice = rename(rename(file, &["Zz 9"]).unwrap(), &[&old]).unwrap();
        let found = stream(&twice, "Workbook");
        assert!(found == stream(&once, "Workbook"), "{shown}");
        compared += 1;
    }
    assert!(compared > 90, "{compared}");
}

// Spec §10.1: the new names count in the Memory Budget.
#[test]
fn the_new_names_count_in_the_memory_budget() {
    let options = EditOptions::default().memory_budget(1024 * 1024);
    let mut editor: Edited = Editor::open(Cursor::new(xls(&["A"])), options).unwrap();
    let mut names = ["B", "A"].into_iter().cycle().take(20_000);
    let error = names.find_map(|name| editor.rename_sheet(0, name).err());
    assert_eq!(error.unwrap().kind(), ErrorKind::MemoryBudgetExceeded);
}

// A text stays as it is, and so does a Workbook without Document Properties.
#[test]
fn a_text_with_the_old_name_stays() {
    let file = save(xls(&["Data"]), |editor| {
        editor.set_cell(0, 0, cites("=INDIRECT(\"Data!A1\")+Data!B1"))
    });
    let saved = save(file, |editor| editor.rename_sheet("DATA", "New"));
    assert_eq!(formulas(&saved, 0), ["=INDIRECT(\"Data!A1\")+New!B1"]);
}
