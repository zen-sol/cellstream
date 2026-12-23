//! The `Theme` record of an xls when reading ([MS-XLS] 2.4.326, 2.4.62
//! `ContinueFrt12`; spec §9.2): the colours that the `XFExt` records name.

use std::io::{Cursor, Read};

use super::record::kind;
use super::records::Records;
use crate::le::u32_at;
use crate::memory::{Charge, MemoryBudget};
use crate::xlsx::{ThemeColors, read_theme};
use crate::zip_source::ZipSource;
use crate::{Color, ErrorKind, Result};

/// `FrtHeader` and `FrtRefHeader`, before the data of `Theme` and of
/// `ContinueFrt12`.
const FRT_HEADER: usize = 12;
/// The `dwThemeVersion` values that, without contents, name the theme of
/// Office 2007, as Excel reads them.
const OFFICE_2007_VERSIONS: [u32; 2] = [124_226, 123_820];
/// The Theme part in the ZIP of the record.
const PART: &str = "theme/theme/theme1.xml";

/// The colours of the theme of Office 2007, in the order of [`ThemeColors`],
/// as Excel shows them: `lt1`, `dk1`, `lt2`, `dk2`, the six accents,
/// `hlink`, `folHlink`.
const OFFICE_2007: [Color; 12] = [
    Color::rgb(0xFF, 0xFF, 0xFF),
    Color::rgb(0, 0, 0),
    Color::rgb(0xEE, 0xEC, 0xE1),
    Color::rgb(0x1F, 0x49, 0x7D),
    Color::rgb(0x4F, 0x81, 0xBD),
    Color::rgb(0xC0, 0x50, 0x4D),
    Color::rgb(0x9B, 0xBB, 0x59),
    Color::rgb(0x80, 0x64, 0xA2),
    Color::rgb(0x4B, 0xAC, 0xC6),
    Color::rgb(0xF7, 0x96, 0x46),
    Color::rgb(0, 0, 0xFF),
    Color::rgb(0x80, 0, 0x80),
];

/// The data of the last `Theme` record: the version, then the contents,
/// joined with those of its `ContinueFrt12` records.
#[derive(Default)]
pub(super) struct ThemeRecord {
    data: Vec<u8>,
    /// The record before was the `Theme`, or a continuation of it.
    open: bool,
    charge: Charge,
}

impl ThemeRecord {
    /// Reads the current record if it is the `Theme` or continues it;
    /// `false` for any other, which closes the `Theme`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the record does not fit;
    /// [`ErrorKind::Corrupt`] or [`ErrorKind::Io`] if reading fails.
    pub(super) fn read<R: Read>(
        &mut self,
        kind: u16,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        match kind {
            kind::THEME => {
                self.data.clear();
                self.open = true;
            }
            kind::CONTINUE_FRT12 if self.open => {}
            _ => {
                self.open = false;
                return Ok(false);
            }
        }
        let mut header = [0; FRT_HEADER];
        if records.left() < header.len() {
            return Ok(true);
        }
        records.read(&mut header)?;
        let more = records.left();
        self.charge.reserve(&mut self.data, more, budget)?;
        let start = self.data.len();
        self.data.resize(start + more, 0);
        records.read(&mut self.data[start..])?;
        Ok(true)
    }

    /// The colours of the theme that the record names; the record leaves
    /// the Memory Budget. All are absent, so that the palette colours stay
    /// (user decision 10.6a), without a record, with contents that cannot
    /// be read, and without contents for another version than those of
    /// Office 2007: Excel then takes the theme of its own version.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if reading the contents does not
    /// fit.
    pub(super) fn colors(mut self, budget: &mut MemoryBudget) -> Result<ThemeColors> {
        let colors = match self.data.split_at_checked(4) {
            Some((version, [])) if OFFICE_2007_VERSIONS.contains(&u32_at(version, 0)) => {
                OFFICE_2007.map(Some)
            }
            Some((_, contents)) if !contents.is_empty() => match unzip(contents, budget) {
                Err(error) if error.kind() == ErrorKind::MemoryBudgetExceeded => return Err(error),
                read => read.unwrap_or_default(),
            },
            _ => ThemeColors::default(),
        };
        self.charge.clear(budget);
        Ok(colors)
    }
}

fn unzip(contents: &[u8], budget: &mut MemoryBudget) -> Result<ThemeColors> {
    let mut zip = ZipSource::new(Cursor::new(contents), budget)?;
    let colors = read_theme(&mut zip, Some(PART), budget);
    zip.release(budget);
    colors
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zip_source::tests::zip;

    const ACCENT1: usize = 4;

    /// The colours after `records`, each a type and its data.
    fn colors_of(records: &[(u16, Vec<u8>)]) -> ThemeColors {
        let mut stream = Vec::new();
        for (record, data) in records {
            stream.extend(record.to_le_bytes());
            stream.extend(u16::try_from(data.len()).unwrap().to_le_bytes());
            stream.extend(data);
        }
        let mut records = Records::new(stream.as_slice());
        let mut budget = crate::memory::budget();
        let mut theme = ThemeRecord::default();
        while let Some(record) = records.next().unwrap() {
            theme.read(record, &mut records, &mut budget).unwrap();
        }
        theme.colors(&mut budget).unwrap()
    }

    fn theme(version: u32, contents: &[u8]) -> (u16, Vec<u8>) {
        let mut data = vec![0; FRT_HEADER];
        data.extend(version.to_le_bytes());
        data.extend(contents);
        (kind::THEME, data)
    }

    fn continued(contents: &[u8]) -> (u16, Vec<u8>) {
        let mut data = vec![0; FRT_HEADER];
        data.extend(contents);
        (kind::CONTINUE_FRT12, data)
    }

    fn zipped(accent1: &str) -> Vec<u8> {
        let xml = format!(
            "<a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\">\
             <a:themeElements><a:clrScheme name=\"x\"><a:accent1><a:srgbClr val=\"{accent1}\"/>\
             </a:accent1></a:clrScheme></a:themeElements></a:theme>"
        );
        zip(&[(PART, xml)]).into_inner()
    }

    // Spec §9.2 (user decision 10.6a): the versions of Office 2007 without
    // contents; the colours are those that Excel 16.0.20625 showed.
    #[test]
    fn a_default_version_is_the_theme_of_office_2007() {
        for version in [124_226, 123_820] {
            let colors = colors_of(&[theme(version, &[])]);
            assert_eq!(colors[ACCENT1], Some(Color::rgb(0x4F, 0x81, 0xBD)));
            assert_eq!(colors[1], Some(Color::rgb(0, 0, 0)));
            assert_eq!(colors[11], Some(Color::rgb(0x80, 0, 0x80)));
        }
    }

    // [MS-XLS] 2.4.326: the contents are a ZIP with the Theme part, longer
    // ones continued in ContinueFrt12 (2.4.62); the version does not count.
    #[test]
    fn the_contents_give_their_own_colours() {
        let contents = zipped("112233");
        let (first, rest) = contents.split_at(contents.len() / 2);
        for records in [
            vec![theme(0, &contents)],
            vec![theme(124_226, &contents)],
            vec![theme(0, first), continued(rest)],
        ] {
            let colors = colors_of(&records);
            assert_eq!(colors[ACCENT1], Some(Color::rgb(0x11, 0x22, 0x33)));
            assert_eq!(colors[1], None);
        }
    }

    // Spec §9.2 (user decision 10.6a): no colour of the theme, and no
    // error.
    #[test]
    fn an_unknown_theme_has_no_colours() {
        let contents = zipped("112233");
        let (first, rest) = contents.split_at(contents.len() / 2);
        for records in [
            vec![],
            vec![theme(0, &[])],
            vec![theme(202_300, &[])],
            vec![theme(0, b"not a ZIP")],
            vec![theme(0, &zip(&[("other.xml", "<a/>")]).into_inner())],
            vec![theme(0, &zip(&[(PART, "<a")]).into_inner())],
            vec![(kind::THEME, vec![0; 5])],
            vec![theme(0, first), (kind::XF, vec![0; 20]), continued(rest)],
        ] {
            assert_eq!(colors_of(&records), [None; 12]);
        }
    }
}
