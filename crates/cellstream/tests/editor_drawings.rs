//! The shapes and the charts of an xlsx once the Editor inserts and deletes
//! rows and columns (spec §9.6; #889 12.9f). `move-drawings-excel.xlsx` is what
//! Excel makes of `move-drawings.xlsx` with the same changes.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use cellstream::{ErrorKind, Result, SaveOptions};

use crate::editor::changed_part;
use crate::editor_links::between;
use crate::editor_rename::{Edited, edit, read, refused, save, text, texts};

/// The Relationships part of `part`.
fn relationships(part: &str) -> String {
    let (folder, name) = part.rsplit_once('/').unwrap();
    format!("{folder}/_rels/{name}.rels")
}

/// The drawing of the Sheet numbered `sheet` of `file`.
fn drawing(file: &[u8], sheet: usize) -> String {
    let rels = relationships(&format!("xl/worksheets/sheet{sheet}.xml"));
    let rels = text(file, &rels);
    let mut found = between(&rels, "<Relationship ", ">");
    let tag = found.find(|tag| tag.contains("/drawing\"")).unwrap();
    let target = between(tag, "Target=\"", "\"").next().unwrap();
    target.replace("..", "xl")
}

/// A corner of the anchor `xml`: `c2+127000 r3+63500`, empty without it.
fn corner(xml: &str, name: &str) -> String {
    let (start, end) = (format!("<xdr:{name}>"), format!("</xdr:{name}>"));
    let Some(corner) = between(xml, &start, &end).next() else {
        return String::new();
    };
    let [column, x, row, y] = ["col", "colOff", "row", "rowOff"].map(|field| {
        let start = format!("<xdr:{field}>");
        between(corner, &start, "<").next().unwrap().to_owned()
    });
    format!("c{column}+{x} r{row}+{y}")
}

/// The shapes of the drawing `xml`, each with its corners, in order of name.
fn shapes(xml: &str) -> Vec<String> {
    let mut found = Vec::new();
    for anchor in xml.split("CellAnchor").filter(|a| a.contains("<xdr:from>")) {
        let name = between(anchor, "<xdr:cNvPr ", ">").next().unwrap();
        let name = between(name, "name=\"", "\"").next().unwrap();
        let [from, to] = ["from", "to"].map(|name| corner(anchor, name));
        found.push(format!("{name} {from} {to}"));
    }
    found.sort_unstable();
    found
}

/// The references of the charts and of the shapes of `file`, in order.
fn references(file: &[u8]) -> Vec<String> {
    let mut found = Vec::new();
    for (name, xml) in texts(file) {
        if name.starts_with("xl/charts/chart") {
            found.extend(between(&xml, "<c:f>", "<").map(str::to_owned));
        } else if name.starts_with("xl/drawings/drawing") {
            found.extend(between(&xml, "textlink=\"", "\"").map(str::to_owned));
        }
    }
    found.retain(|text| !text.is_empty());
    found.sort_unstable();
    found
}

/// The fixture, whose first Sheet is `rows`.
fn fixture() -> Vec<u8> {
    read("move-drawings.xlsx")
}

// Spec §9.6 (F9): a shape follows its Cells, only where it starts or not at
// all, as its anchor says; the series and the text of a shape follow theirs. A
// shape all in deleted rows goes, with its chart.
#[test]
fn the_shapes_are_where_excel_puts_them() {
    let saved = save(fixture(), |editor| {
        editor.select_sheet("rows")?;
        editor.insert_rows(4, 2)?;
        editor.delete_rows(7, 1)?;
        editor.insert_rows(1, 1)?;
        editor.insert_rows(3, 1)?;
        editor.select_sheet("columns")?;
        editor.insert_columns(3, 1)?;
        editor.delete_columns(5, 1)?;
        editor.insert_columns(1, 2)?;
        editor.insert_columns(2, 1)?;
        editor.select_sheet("both")?;
        editor.delete_rows(2, 4)?;
        editor.delete_columns(2, 1)?;
        editor.insert_rows(0, 1)?;
        editor.insert_columns(3, 1)?;
        editor.select_sheet("gone")?;
        editor.delete_rows(3, 5)
    });
    let excel = read("move-drawings-excel.xlsx");
    for sheet in 1..=4 {
        let shapes = |file: &[u8]| shapes(&text(file, &drawing(file, sheet)));
        let ours = shapes(&saved);
        assert_eq!(ours, shapes(&excel), "{sheet}");
        assert!(ours.len() >= 9, "{sheet}");
    }
    assert_eq!(references(&saved), references(&excel));
}

/// The names of the parts of `file` that nothing leads to, or that are not
/// there but something does.
fn loose_parts(file: &[u8]) -> Vec<String> {
    let parts = texts(file);
    let has = |name: &str| parts.iter().any(|(part, _)| part == name);
    let mut met = Vec::new();
    for (name, xml) in &parts {
        if let Some((folder, _)) = name.split_once("_rels/") {
            for tag in between(xml, "<Relationship ", ">") {
                let target = between(tag, "Target=\"", "\"").next().unwrap();
                let parent = folder.trim_end_matches('/').rsplit_once('/');
                let parent = parent.map_or("", |(parent, _)| parent);
                met.push(match target.strip_prefix("../") {
                    Some(target) => format!("{parent}/{target}"),
                    None => format!("{folder}{target}"),
                });
            }
        }
        if name == "[Content_Types].xml" {
            let declared = between(xml, "PartName=\"/", "\"");
            let missing = declared.filter(|part| !has(part));
            assert_eq!(missing.collect::<Vec<_>>(), [""; 0]);
        }
    }
    let loose = parts.iter().filter(|(name, _)| {
        let is_part = !name.contains("_rels/") && name != "[Content_Types].xml";
        is_part && !met.contains(name)
    });
    let loose = loose.map(|(name, _)| name.clone());
    loose
        .chain(met.iter().filter(|name| !has(name)).cloned())
        .collect()
}

// Spec §9.6: the chart of a shape that goes leaves nothing in the file, and its
// series, whose Cells go too, do not count.
#[test]
fn a_chart_over_deleted_rows_goes_with_its_parts() {
    let file = fixture();
    let charts = |file: &[u8]| {
        let parts = texts(file).into_iter().map(|(name, _)| name);
        parts.filter(|name| name.starts_with("xl/charts/")).count()
    };
    assert_eq!((charts(&file), loose_parts(&file)), (8, vec![]));
    let saved = save(file.clone(), |editor| {
        editor.select_sheet("gone")?;
        editor.delete_rows(3, 5)
    });
    assert_eq!((charts(&saved), loose_parts(&saved)), (7, vec![]));

    // A chart that a shape that stays shows too.
    let part = drawing(&file, 4);
    let xml = text(&file, &part);
    let ids: Vec<_> = between(&xml, "r:id=\"", "\"").collect();
    assert_eq!(ids.len(), 2);
    let file = changed_part(file.clone(), &part, |xml| xml.replace(ids[1], ids[0]));
    let saved = save(file, |editor| {
        editor.select_sheet("gone")?;
        editor.delete_rows(3, 3)
    });
    assert_eq!(shapes(&text(&saved, &part)).len(), 11);
    assert_eq!(charts(&saved), 8);
}

/// The fixture with `anchors` as the only shapes of the Sheet `rows`.
fn with_anchors(anchors: &str) -> Vec<u8> {
    changed_part(fixture(), &drawing(&fixture(), 1), |xml| {
        let start = xml.find("<xdr:twoCellAnchor").unwrap();
        format!("{}{anchors}</xdr:wsDr>", &xml[..start])
    })
}

/// A corner at a column and a row, with their offsets.
fn at(name: &str, [column, x, row, y]: [&str; 4]) -> String {
    format!(
        "<xdr:{name}><xdr:col>{column}</xdr:col><xdr:colOff>{x}</xdr:colOff><xdr:row>{row}\
         </xdr:row><xdr:rowOff>{y}</xdr:rowOff></xdr:{name}>"
    )
}

/// A shape of the `kind` `name`, with the corners `corners`.
fn anchor(kind: &str, name: &str, corners: &str) -> String {
    let element = kind.split(' ').next().unwrap();
    format!(
        "<xdr:{kind}>{corners}<xdr:sp macro=\"\" textlink=\"\"><xdr:nvSpPr><xdr:cNvPr id=\"2\" \
         name=\"{name}\"/><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr/></xdr:sp><xdr:clientData/>\
         </xdr:{element}>"
    )
}

/// The drawing of the Sheet `rows` with only `anchors`, after `change`.
fn followed(anchors: &str, change: impl FnOnce(&mut Edited) -> Result<()>) -> String {
    let saved = save(with_anchors(anchors), change);
    text(&saved, &drawing(&saved, 1))
}

// Spec §9.6, [ECMA-376-1] §20.5.2.1, §20.5.2.24: one with only the first corner
// follows it, one without Cells stays, and one that another program may not
// know is found too; all the rest of the part is as it was.
#[test]
fn the_other_anchors_follow_what_they_have() {
    let one = |row: &str| at("from", ["2", "10", row, "20"]) + "<xdr:ext cx=\"9\" cy=\"9\"/>";
    let absolute = "<xdr:absoluteAnchor><xdr:pos x=\"0\" y=\"0\"/><xdr:ext cx=\"9\" cy=\"9\"/>\
                    <xdr:clientData/></xdr:absoluteAnchor>";
    let two =
        |row: &str, end: &str| at("from", ["2", "0", row, "7"]) + &at("to", ["3", "0", end, "8"]);
    let all = |[first, second, end]: [&str; 3]| {
        let choice = anchor("twoCellAnchor", "b", &two(second, end));
        format!(
            "{}{absolute}<mc:AlternateContent xmlns:mc=\"http://schemas.openxmlformats.org/\
             markup-compatibility/2006\"><mc:Choice Requires=\"xdr\">{choice}</mc:Choice>\
             <mc:Fallback/></mc:AlternateContent><!-- end -->",
            anchor("oneCellAnchor", "a", &one(first))
        )
    };
    let file = all(["5", "5", "8"]);
    let after = |anchors: &[&str; 3]| {
        let file = with_anchors(&all(*anchors));
        text(&file, &drawing(&file, 1))
    };
    let found = followed(&file, |e| e.insert_rows(5, 2));
    assert_eq!(found, after(&["7", "7", "10"]));
    let found = followed(&file, |e| e.insert_rows(6, 2));
    assert_eq!(found, after(&["5", "5", "10"]));
    assert_eq!(
        followed(&file, |e| e.insert_rows(9, 2)),
        after(&["5", "5", "8"])
    );
    // In its first row: it keeps its size, and starts where the row was.
    let found = followed(&file, |e| e.delete_rows(5, 1));
    assert_eq!(shapes(&found), ["a c2+10 r5+0 ", "b c2+0 r5+0 c3+0 r7+8"]);
    let found = followed(&file, |e| e.delete_rows(5, 4));
    assert_eq!(shapes(&found), ["a c2+10 r5+0 "]);
}

// Spec §9.6 (F8), `generation-log-move-drawings.json`: a shape cannot go off
// the Sheet.
#[test]
fn a_shape_is_not_pushed_off_the_sheet() {
    let corners =
        |end: &str| at("from", ["0", "0", "1048573", "0"]) + &at("to", ["2", "9", end, "9"]);
    for kind in ["twoCellAnchor", "twoCellAnchor editAs=\"oneCell\""] {
        let file = with_anchors(&anchor(kind, "a", &corners("1048574")));
        let saved = save(file.clone(), |e| e.insert_rows(20, 1));
        let xml = text(&saved, &drawing(&saved, 1));
        assert_eq!(shapes(&xml), ["a c0+0 r1048574+0 c2+9 r1048575+9"]);
        for (end, count) in [("1048574", 2), ("1048575", 1)] {
            let file = with_anchors(&anchor(kind, "a", &corners(end)));
            let error = refused(file, |e| e.insert_rows(20, count));
            assert_eq!(error.kind(), ErrorKind::EditRefused, "{kind} {end}");
            assert_eq!(error.location().sheet(), Some("rows"));
            assert!(error.location().part().unwrap().contains("drawing"));
        }
    }
    // One that keeps its size, without the high row that was under it.
    let kind = "twoCellAnchor editAs=\"oneCell\"";
    let file = with_anchors(&anchor(kind, "a", &corners("1048575")));
    let file = changed_part(file, "xl/worksheets/sheet1.xml", |xml| {
        let high = "<row r=\"1048575\" ht=\"400\" customHeight=\"1\"/></sheetData>";
        xml.replace("</sheetData>", high)
    });
    let error = refused(file, |e| e.delete_rows(1_048_574, 1));
    assert_eq!(error.kind(), ErrorKind::EditRefused);
}

// Spec §9.6 (F9): a corner that cannot be read is never guessed.
#[test]
fn a_shape_whose_cells_cannot_be_read_is_refused() {
    let corners = at("from", ["0", "0", "1", "0"]) + &at("to", ["2", "0", "3", "0"]);
    let good = anchor("twoCellAnchor", "a", &corners);
    for bad in [
        good.replace(">3<", ">x<"),
        good.replace(">3<", "><"),
        good.replace(">3<", ">-3<"),
        good.replace("<xdr:rowOff>0</xdr:rowOff></xdr:to>", "</xdr:to>"),
        good.replace(&at("to", ["2", "0", "3", "0"]), ""),
        good.replace("twoCellAnchor>", "twoCellAnchor editAs=\"some\">"),
    ] {
        let error = refused(with_anchors(&bad), |editor| editor.insert_rows(0, 1));
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{bad}");
        assert_eq!(error.location().sheet(), Some("rows"), "{bad}");
    }
    // It does not matter where nothing moves.
    let bad = good.replace(">3<", ">x<");
    let mut editor = edit(with_anchors(&bad));
    editor.select_sheet("gone").unwrap();
    editor.insert_rows(0, 1).unwrap();
    editor.save(Vec::new(), SaveOptions::default()).unwrap();
}

// Spec §9.6 (F3): a series, or the text of a shape, that would be left without
// its Cells; a chart in another Sheet follows them.
#[test]
fn a_chart_is_not_left_without_its_cells() {
    // The text of a shape shows B9.
    let error = refused(fixture(), |editor| {
        editor.select_sheet("columns")?;
        editor.delete_rows(8, 1)
    });
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    let part = error.location().part().unwrap().to_owned();
    assert_eq!(part, drawing(&fixture(), 2));

    // The series of both charts, in column B.
    let part = drawing(&fixture(), 1);
    let file = changed_part(fixture(), &part, |xml| xml.replace("rows!$B$9", ""));
    let error = refused(file.clone(), |editor| editor.delete_columns(1, 1));
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert!(error.location().part().unwrap().starts_with("xl/charts/"));

    let file = changed_part(fixture(), &part, |xml| {
        xml.replace("rows!$B$9", "gone!$B$9")
    });
    let before = references(&file);
    let saved = save(file, |editor| {
        editor.select_sheet("gone")?;
        editor.insert_rows(8, 1)
    });
    let expected = before.iter().map(|text| {
        let text = text.replace("gone!$B$9", "gone!$B$10");
        if text.starts_with("gone!") {
            text.replace("$12", "$13")
        } else {
            text
        }
    });
    let mut expected: Vec<_> = expected.collect();
    expected.sort_unstable();
    assert_eq!(references(&saved), expected);
}

// Spec §9.6 (F9): the look of a point is of its place in the series, which does
// not move yet.
#[test]
fn a_chart_with_points_of_their_own_is_refused_for_now() {
    let file = changed_part(fixture(), "xl/charts/chart1.xml", |xml| {
        let point = "<c:invertIfNegative val=\"0\"/><c:dPt><c:idx val=\"2\"/></c:dPt>";
        let new = xml.replacen("<c:invertIfNegative val=\"0\"/>", point, 1);
        assert_ne!(new, xml);
        new
    });
    let error = refused(file, |editor| editor.insert_rows(0, 1));
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(error.location().part(), Some("xl/charts/chart1.xml"));
}
