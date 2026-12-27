//! One xlsx and one xls per Number Format, `<line>.xlsx` and `<line>.xls`, and
//! the formats in `formats.txt`, for the verdicts of Excel on them
//! (`make-fixtures.ps1 -Only number-format-verdicts`). The writers refuse some
//! of them, so each file is written with a stand-in of the same length, which
//! is then replaced.
//!
//! `cargo run --example number_format_verdicts -- <folder>`

#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "an example: bad arguments end it"
)]

use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::Path;

use cellstream::{CellInput, Format, Style, WriteOptions, Writer};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

/// The formats of spec §5.3.1 (#183, #67, #810): the ones cellstream takes,
/// the ones it refuses, then `[DBNum]` with the locales.
#[rustfmt::skip]
const FORMATS: &[&str] = &[
    "DD/MM/YYYY", "dd/mm/yyyy", "YYYY-MM-DD HH:MM:SS", "HH:MM", "hh:mm AM/PM", "hh:mm am/pm",
    "[RED]0", "[Red]0", "[red]0", "0;0;0;[Red]@", "\"\"0", "0\"\"", "[$€-410] #,##0.00",
    "€ #,##0.00", "#,##0.00 €", "0 \"kg\"", "yyyy年m月", "D MMMM YYYY", "DDDD", "GENERAL",
    "general", "General", "0,00", "0.0.0", "[Blue][>5]0", "[>5][Blue]0", "[COLOR3]0",
    "[Color 3]0", "0E+00", "S", "ss.000", "[HH]:MM", "# ??/??", "yyyy\"/\"mm", "%0", "0%", "Dd",
    "mmmmmm", "yyy", "0 x", "@@", "0/0", "(0)", "+0", "0!", "0^2", "0&1", "0=1", "0<1", "0{1}",
    "0'a'", "0`", "0;[Red]-0", "0 ]", "0 k", "0 à", "0 \\é", "0 |", "1/2", "0 0/1 x", ".", "%",
    "0[Red]", "[h][>5]", "[>5]0", "[h] h", "[m] m", "General x", "h:mm General", "h.", "yyyy ,",
    "@,", "@\\/", "@\"/\"@", "@ AM/PM/", "AM/PM /@", "[$]0", "ggge",
    "[$-411]ggge\"年\"m\"月\"d\"日\"", "aaaa", "e", "bb", "B2yyyy/mm/dd", "gg\"年\"m\"月\"",
    "Generall", "dd.mm.yyyy", "d mmmm, yyyy",

    "0.00 kg", "Standard", "E+00", "0e+00", "ss.0000", "\\", "0\\", "\"abc", "0_", "0*",
    "0;;;;@", "0 b", "0 n", "0 N", "0 [", "0 \"a", "0 é", "0 ñ", "0 ḋ", "n", "E", "yyyy B",
    "@y", "x/x", "@/", "/@", "@ / @", "0;0;0;@ / @", "@/ AM/PM", "0/", "E+0", "[h] [m]",
    "0;0;[>5]0", "0[Red][Blue]", "[ Red]0", "0 \u{1}", "gg/mm/aaaa", "AAAA-MM-GG", "g/mm/aa",
    "gg mm aaaa", "mm/gg/aaaa", "gg\"/\"mm\"/\"aaaa",

    "[DBNum0]0", "[DBNum0][$-411]0", "[DBNum0][$-412]0", "[DBNum0][$-804]0", "[DBNum0][$-404]0",
    "[DBNum0][$-409]0", "[DBNum0][$-410]0",
    "[DBNum1]0", "[DBNum1][$-411]0", "[DBNum1][$-412]0", "[DBNum1][$-804]0", "[DBNum1][$-404]0",
    "[DBNum1][$-409]0", "[DBNum1][$-410]0",
    "[DBNum2]0", "[DBNum2][$-411]0", "[DBNum2][$-412]0", "[DBNum2][$-804]0", "[DBNum2][$-404]0",
    "[DBNum2][$-409]0", "[DBNum2][$-410]0",
    "[DBNum3]0", "[DBNum3][$-411]0", "[DBNum3][$-412]0", "[DBNum3][$-804]0", "[DBNum3][$-404]0",
    "[DBNum3][$-409]0", "[DBNum3][$-410]0",
    "[DBNum4]0", "[DBNum4][$-411]0", "[DBNum4][$-412]0", "[DBNum4][$-804]0", "[DBNum4][$-404]0",
    "[DBNum4][$-409]0", "[DBNum4][$-410]0",
    "[DBNum5]0", "[DBNum5][$-411]0", "[DBNum5][$-412]0", "[DBNum5][$-804]0", "[DBNum5][$-404]0",
    "[DBNum5][$-409]0", "[DBNum5][$-410]0",
    "[$-804][DBNum1]0", "[dbnum1]0", "[DBNUM1]0", "[DBNum]0", "[DBNum01]0", "[DBNum10]0",
    "[DBNum1][DBNum2]0", "[DBNum1][Red]0", "[Red][DBNum1]0", "[DBNum1][>5]0", "[>5][DBNum1]0",
    "[>5][DBNum1]0;0", "0[DBNum1]", "[DBNum1]General", "[DBNum1]", "[DBNum1]@",
    "[DBNum1]yyyy\"年\"m\"月\"", "[DBNum1]yyyy\"年\"m\"月\"d\"日\"", "[DBNum1]h:mm",
    "[DBNum1][h]:mm", "[DBNum1]# ?/?", "[DBNum1]0.00E+00", "0;[DBNum1]0", "0;0;0;[DBNum1]@",
    "[DBNum1][$-804]General;[Red]0", "[DBNum1][$-F800]dddd", "[DBNum1][$€-411]0", "[NatNum1]0",
    "[$-1130411]0", "[DBNum1][$-1030411]0",
];

/// 2024-02-29 13:05.
const VALUE: f64 = 45_351.545_138_888_89;

/// A format of `units` UTF-16 units that no format has built in, stored in xls
/// with two bytes per character when `wide`.
fn stand_in(units: usize, wide: bool) -> String {
    (if wide { "年" } else { "#" }).repeat(units)
}

/// The characters of an `XLUnicodeString` with its count ([MS-XLS] 2.5.294).
fn xl_string(text: &str, wide: bool) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut bytes = u16::try_from(units.len()).unwrap().to_le_bytes().to_vec();
    bytes.push(u8::from(wide));
    for unit in units {
        bytes.extend_from_slice(&unit.to_le_bytes()[..if wide { 2 } else { 1 }]);
    }
    bytes
}

fn written(format: Format, number_format: &str) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
    let mut style = Style::default();
    style.number_format = Some(number_format.into());
    let id = writer.add_style(style).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    writer
        .add_row(0, [(0, CellInput::new(VALUE).with_style(id))], None)
        .unwrap();
    writer.finish().unwrap()
}

fn xls(format: &str) -> Vec<u8> {
    let wide = format.chars().any(|c| u32::from(c) > 0xFF);
    let stand_in = stand_in(format.encode_utf16().count(), wide);
    let mut file = written(Format::Xls, &stand_in);
    let (old, new) = (xl_string(&stand_in, wide), xl_string(format, wide));
    let found: Vec<usize> = (0..file.len())
        .filter(|&at| file[at..].starts_with(&old))
        .collect();
    let [at] = found.as_slice() else {
        panic!("{format}: {} Format records", found.len());
    };
    file[*at..at + new.len()].copy_from_slice(&new);
    file
}

fn xlsx(format: &str) -> Vec<u8> {
    let stand_in = stand_in(format.encode_utf16().count(), false);
    let escaped = format
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        // XML 1.0 holds no U+0001 (ECMA-376 §22.9.2.19).
        .replace('\u{1}', "_x0001_");
    let mut source = ZipArchive::new(Cursor::new(written(Format::Xlsx, &stand_in))).unwrap();
    let mut target = ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..source.len() {
        let mut part = source.by_index(index).unwrap();
        let name = part.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        part.read_to_end(&mut bytes).unwrap();
        if name == "xl/styles.xml" {
            let text = String::from_utf8(bytes).unwrap();
            let old = format!("formatCode=\"{stand_in}\"");
            assert_eq!(text.matches(&old).count(), 1, "{format}");
            bytes = text
                .replace(&old, &format!("formatCode=\"{escaped}\""))
                .into_bytes();
        }
        target
            .start_file(name, SimpleFileOptions::default())
            .unwrap();
        target.write_all(&bytes).unwrap();
    }
    target.finish().unwrap().into_inner()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder] = args.as_slice() else {
        panic!("usage: number_format_verdicts <folder>");
    };
    let folder = Path::new(folder);
    let mut list = String::new();
    for (line, format) in FORMATS.iter().enumerate() {
        fs::write(folder.join(format!("{line}.xlsx")), xlsx(format)).unwrap();
        fs::write(folder.join(format!("{line}.xls")), xls(format)).unwrap();
        list.push_str(&format.replace('\u{1}', "\\u{1}"));
        list.push('\n');
    }
    fs::write(folder.join("formats.txt"), list).unwrap();
}
