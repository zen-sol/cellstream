//! The sparklines and the links of an xlsx once the Editor inserts and deletes
//! rows and columns (spec §9.6; #889 12.9c3). `move-links-excel.xlsx` is what
//! Excel makes of `move-links.xlsx` with the same changes.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::{Cursor, Write};

use cellstream::{ErrorKind, Result};

use crate::editor::changed_part;
use crate::editor_moves::{applied, body, followed};
use crate::editor_rename::{Edited, read, refused, save, text, xlsx};

const SHEET: &str = "xl/worksheets/sheet1.xml";
const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// `file` with the new part `name`, which is `text`.
fn with_new_part(file: Vec<u8>, name: &str, text: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new_append(Cursor::new(file)).unwrap();
    zip.start_file(name, zip::write::SimpleFileOptions::DEFAULT)
        .unwrap();
    zip.write_all(text.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}

/// What is in `text` between each `from` and the next `to`.
pub(crate) fn between<'a>(
    text: &'a str,
    from: &'a str,
    to: &'a str,
) -> impl Iterator<Item = &'a str> {
    let found = text.split(from).skip(1);
    found.map(move |rest| rest.split(to).next().unwrap())
}

/// A sparkline of `cell` that shows `data`.
fn sparkline(cell: &str, data: &str) -> String {
    format!("<x14:sparkline><xm:f>{data}</xm:f><xm:sqref>{cell}</xm:sqref></x14:sparkline>")
}

/// A group of `sparklines`, with the Cells of its dates or without.
fn group(dates: &str, sparklines: &str) -> String {
    let dates = if dates.is_empty() {
        String::new()
    } else {
        format!("<xm:f>{dates}</xm:f>")
    };
    format!(
        "<x14:sparklineGroup type=\"column\"><x14:colorSeries rgb=\"FF376092\"/>{dates}\
         <x14:sparklines>{sparklines}</x14:sparklines></x14:sparklineGroup>"
    )
}

/// The `extLst` with the `groups` of sparklines.
fn grouped(groups: &str) -> String {
    let space = "http://schemas.microsoft.com/office";
    format!(
        "<extLst xmlns:x14=\"{space}/spreadsheetml/2009/9/main\" \
         xmlns:xm=\"{space}/excel/2006/main\"><ext uri=\"1\"><x14:sparklineGroups>{groups}\
         </x14:sparklineGroups></ext></extLst>"
    )
}

// Spec §9.6, [MS-XLSX] 2.6.7: a sparkline goes with its Cell and cites what it
// did; a group goes with its last one, and the `ext` with the last group.
#[test]
fn a_sparkline_follows_its_cell_and_its_data() {
    let two = sparkline("F3", "Data!A3:D3") + &sparkline("F4", "Data!A4:D4");
    let file = grouped(&(group("Data!A1:D1", &two) + &group("", &sparkline("G9", "A9"))));

    let moved = sparkline("F4", "Data!A4:D4") + &sparkline("F5", "Data!A5:D5");
    let moved = group("Data!A2:D2", &moved) + &group("", &sparkline("G10", "A10"));
    assert_eq!(followed(&file, |e| e.insert_rows(0, 1)), grouped(&moved));
    // The new Cell after a sparkline has none.
    let after = file.replace("G9", "G10").replace("A9", "A10");
    assert_eq!(followed(&file, |e| e.insert_rows(4, 1)), after);

    let one = group("Data!A1:D1", &sparkline("F3", "Data!A3:D3"));
    let left = one + &group("", &sparkline("G8", "A8"));
    assert_eq!(followed(&file, |e| e.delete_rows(3, 1)), grouped(&left));
    // The dates of the first group, deleted too, do not count without it.
    let last = grouped(&group("", &sparkline("G5", "A5")));
    assert_eq!(followed(&file, |e| e.delete_rows(0, 4)), last);
    assert_eq!(followed(&file, |e| e.delete_rows(0, 9)), "");

    // One without data, and what a change does not touch.
    let empty = "<x14:sparkline><xm:sqref>F3</xm:sqref></x14:sparkline>";
    let found = followed(&grouped(&group("", empty)), |e| e.insert_rows(0, 1));
    assert_eq!(found, grouped(&group("", &empty.replace("F3", "F4"))));
    let far = grouped(
        "<x14:sparklineGroup  type='line'><!-- a --><x14:sparklines ><x14:sparkline><xm:f>A1</xm:f>\
         <xm:sqref> F1 </xm:sqref></x14:sparkline></x14:sparklines></x14:sparklineGroup>",
    );
    assert_eq!(followed(&far, |e| e.insert_rows(5, 1)), far);
}

// Spec §9.6 (F3): one that is left without its data, or without the dates of
// its group, and one whose Cell cannot be read.
#[test]
fn a_sparkline_that_cannot_follow_is_refused() {
    for groups in [
        group("", &sparkline("F9", "Data!A3:D3")),
        group("Data!A3:D3", &sparkline("F9", "Data!A9:D9")),
        group("", &sparkline("F9:F10", "Data!A9:D9")),
        group("", &sparkline("", "Data!A9:D9")),
    ] {
        let file = applied(&grouped(&groups));
        let error = refused(file, |editor| editor.delete_rows(2, 1));
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{groups}");
        assert_eq!(error.location().sheet(), Some("Data"), "{groups}");
        assert_eq!(error.location().part(), Some(SHEET), "{groups}");
    }
}

// Those of a Sheet that does not move cite the Cells of one that does, by its
// new name.
#[test]
fn a_sparkline_of_another_sheet_follows() {
    let part = "xl/worksheets/sheet2.xml";
    let file = changed_part(xlsx(&["a", "b"], &["1"]), part, |xml| {
        let groups = grouped(&group("a!A3:A6", &sparkline("F3", "a!B3:B6")));
        xml.replace("</worksheet>", &format!("{groups}</worksheet>"))
    });
    let saved = save(file, |editor| {
        editor.insert_rows(3, 1)?;
        editor.rename_sheet("a", "z")
    });
    let groups = group("z!A3:A7", &sparkline("F3", "z!B3:B7"));
    let xml = text(&saved, part);
    assert!(xml.contains(&grouped(&groups)), "{xml}");
}

/// The links `links`, each with its Cells and its other attributes.
fn linked(links: &[(&str, &str)]) -> String {
    let links = links
        .iter()
        .map(|(cells, more)| format!("<hyperlink ref=\"{cells}\" {more}/>"));
    format!("<hyperlinks>{}</hyperlinks>", links.collect::<String>())
}

/// The links of `xml`, each with its Cells and the place where it leads.
fn links(xml: &str) -> Vec<(&str, &str)> {
    let value = |link, name| between(link, name, "\"").next().unwrap_or_default();
    let links = between(xml, "<hyperlink ", ">");
    links
        .map(|link| (value(link, "ref=\""), value(link, "location=\"")))
        .collect()
}

// Spec §9.6 (F4), [ECMA-376-1] §18.3.1.47: a link follows its Cells, as in
// Excel, and the Cells where it leads, which Excel does not follow; if those
// are deleted it stays as it was.
#[test]
fn a_link_follows_its_cells_and_where_it_leads() {
    type Change = fn(&mut Edited) -> Result<()>;
    // The Cells, the place, and all the links after the change.
    type Case = (
        &'static str,
        &'static str,
        Change,
        &'static [(&'static str, &'static str)],
    );
    let insert: Change = |editor| editor.insert_rows(1, 1);
    let delete: Change = |editor| editor.delete_rows(4, 1);
    let cases: [Case; 14] = [
        ("A1:B2", "Data!A5", insert, &[("A1:B3", "Data!A6")]),
        ("A1", "Data!A1:A2", insert, &[("A1", "Data!A1:A3")]),
        ("B2", "Data!$A$5", insert, &[("B3", "Data!$A$6")]),
        ("B2", "A5", insert, &[("B3", "A6")]),
        ("B2", "'Data'!5:5", insert, &[("B3", "'Data'!6:6")]),
        ("B2", "total", insert, &[("B3", "total")]),
        ("B2", "Other!A5", insert, &[("B3", "Other!A5")]),
        ("B1:B1048576", "x", insert, &[("B1:B1048576", "x")]),
        // An empty Cell at the end of the grid, as in Excel.
        ("A1048576", "Data!A1", insert, &[]),
        ("A4:A5", "Data!A5", delete, &[("A4", "Data!A5")]),
        ("A6", "Data!A7", delete, &[("A5", "Data!A6")]),
        ("A9", "Data!A4:A5", delete, &[("A8", "Data!A4:A4")]),
        ("A5:B5", "Data!A7", delete, &[]),
        // A link after its last Cell does not widen.
        ("A1", "", insert, &[("A1", "")]),
    ];
    for (cells, place, change, expected) in cases {
        let place = format!("location=\"{place}\"");
        let found = followed(&linked(&[(cells, &place)]), change);
        assert_eq!(links(&found), expected, "{cells} {place}");
        assert_eq!(found.is_empty(), expected.is_empty(), "{cells} {place}");
    }

    // The Cells of a link, or the place where it leads, that cannot be read.
    for link in [("A", "location=\"x\""), ("A1", "location=\"Data!R5C1\"")] {
        let error = refused(applied(&linked(&[link])), insert);
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{link:?}");
        assert_eq!(error.location().sheet(), Some("Data"), "{link:?}");
    }
}

/// A Relationships part with links outside the Workbook, by their ids.
fn relationships(ids: &[&str]) -> String {
    let all = ids.iter().map(|id| {
        format!(
            "<Relationship Id=\"{id}\" Type=\"{OFFICE}/hyperlink\" \
             Target=\"http://example.com/{id}\" TargetMode=\"External\"/>"
        )
    });
    let all = all.collect::<String>();
    format!("<Relationships xmlns=\"{PACKAGE}\">{all}</Relationships>")
}

// The relationship of a link outside the Workbook goes with the last link that
// has it, as in Excel: nothing is left of what was in the deleted Cells.
#[test]
fn the_relationship_of_a_link_goes_with_it() {
    let id = |id: &str| format!("xmlns:r=\"{OFFICE}\" r:id=\"{id}\"");
    let (gone, both, left) = (id("gone"), id("both"), id("left"));
    let of_sheet = linked(&[("A2", &gone), ("B2", &both), ("A5", &both), ("A6", &left)]);
    let part = "xl/worksheets/_rels/sheet1.xml.rels";
    let all = relationships(&["gone", "both", "left"]);
    let file = with_new_part(applied(&of_sheet), part, &all);

    let saved = save(file.clone(), |editor| editor.delete_rows(1, 1));
    let found = body(&saved);
    let cells: Vec<_> = links(&found).iter().map(|(cells, _)| *cells).collect();
    assert_eq!(cells, ["A4", "A5"]);
    assert_eq!(text(&saved, part), relationships(&["both", "left"]));
    let saved = save(file, |editor| editor.insert_rows(1, 1));
    assert_eq!(text(&saved, part), all);
}

// The link of a shape is the target of a relationship, also with `%20`.
#[test]
fn the_link_of_a_shape_follows() {
    let part = "xl/drawings/_rels/drawing9.xml.rels";
    let to = |place: &str| {
        format!(
            "<Relationships xmlns=\"{PACKAGE}\"><Relationship Id=\"r\" \
             Type=\"{OFFICE}/hyperlink\" Target=\"#{place}\"/></Relationships>"
        )
    };
    for (old, new) in [
        ("'my own'!A5", "'my own'!A6"),
        ("'my%20own'!A5", "'my own'!A6"),
        ("b!A5", "'other one'!A5"),
        ("total", "total"),
    ] {
        let file = with_new_part(xlsx(&["my own", "b"], &["1"]), part, &to(old));
        let saved = save(file, |editor| {
            editor.insert_rows(1, 1)?;
            editor.rename_sheet("b", "other one")
        });
        assert_eq!(text(&saved, part), to(new), "{old}");
    }
}

/// The sparklines of the worksheet `part` of `file`, each with its Cell, its
/// data and the dates of its group, and the Cells of its links.
fn sparklines_and_links(file: &[u8], part: &str) -> Vec<String> {
    let xml = text(file, part);
    let mut found = Vec::new();
    for group in between(&xml, "<x14:sparklineGroup ", "</x14:sparklineGroup>") {
        let (header, lines) = group.split_once("<x14:sparklines>").unwrap();
        let dates = between(header, "<xm:f>", "<").collect::<String>();
        for line in between(lines, "<x14:sparkline>", "</x14:sparkline>") {
            let cell = between(line, "<xm:sqref>", "<").collect::<String>();
            let data = between(line, "<xm:f>", "<").collect::<String>();
            found.push(format!("{cell} {data} {dates}"));
        }
    }
    found.extend(links(&xml).iter().map(|(cells, _)| (*cells).to_owned()));
    found.sort_unstable();
    found
}

// Spec §9.6: what Excel makes of the sparklines and of the Cells of the links
// with the same changes, `Build-MoveLinks` of `make-fixtures.ps1`.
#[test]
fn sparklines_and_links_follow_as_in_excel() {
    let saved = save(read("move-links.xlsx"), |editor| {
        editor.select_sheet("lines")?;
        editor.insert_columns(2, 1)?;
        editor.delete_rows(3, 1)?;
        editor.insert_rows(1, 1)?;
        editor.delete_rows(0, 1)?;
        editor.select_sheet("gone")?;
        editor.delete_rows(2, 2)?;
        editor.select_sheet("links")?;
        editor.delete_rows(11, 1)?;
        editor.delete_rows(9, 1)?;
        editor.insert_rows(5, 1)?;
        editor.insert_rows(1, 1)?;
        editor.insert_columns(0, 1)?;
        editor.select_sheet("data")?;
        editor.insert_rows(3, 1)
    });
    let excel = read("move-links-excel.xlsx");
    let mut count = 0;
    for sheet in 2..=4 {
        let part = format!("xl/worksheets/sheet{sheet}.xml");
        let ours = sparklines_and_links(&saved, &part);
        assert_eq!(ours, sparklines_and_links(&excel, &part), "{part}");
        count += ours.len();
    }
    assert_eq!(count, 10);
    // Where they lead, which Excel leaves as it was.
    let xml = text(&saved, "xl/worksheets/sheet4.xml");
    let places: Vec<_> = links(&xml).iter().map(|(_, place)| *place).collect();
    assert_eq!(
        places,
        ["data!A6", "data!A6:B7", "total", "", "'links'!B11"]
    );
    let rels = text(&saved, "xl/worksheets/_rels/sheet4.xml.rels");
    assert!(rels.contains("example.com/\"") && !rels.contains("gone"));
    let rels = text(&saved, "xl/worksheets/_rels/sheet3.xml.rels");
    assert!(!rels.contains("<Relationship "), "{rels}");
}
