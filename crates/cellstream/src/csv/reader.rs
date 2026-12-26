//! The csv reader: the records of the tokenizer as the rows of one Sheet
//! (spec §9.4).

use std::cell::Cell;
use std::fmt;
use std::io::Read;
use std::marker::PhantomData;

use super::infer::{Forms, infer};
use super::tokenizer::Tokenizer;
use crate::error::{Error, ErrorKind, Location, Poison, Result};
use crate::memory::MemoryBudget;
use crate::options::ReadOptions;
use crate::reader::{LendRows, Rows, find_sheet};
use crate::row::{RowBuffer, RowRef};
use crate::{
    CellRange, ColumnWidths, DocumentProperties, Format, PageOrientation, SheetInfo, SheetSelector,
    SheetVisibility, Style, StyleId, UnreadContent, Value,
};

/// A csv open for Streaming Read, from a source that needs no
/// [`Seek`](std::io::Seek): one visible Sheet, `Sheet1`, read once, with
/// the methods of the facade [`Reader`](crate::Reader) (spec §9.4).
///
/// # Examples
///
/// ```
/// use cellstream::{ReadOptions, Value, csv};
///
/// let mut reader = csv::Reader::open(&b"a,b\r\n\r\n1,2\r\n"[..], ReadOptions::default())?;
/// reader.select_sheet(0)?;
/// let row = reader.next_row()?.unwrap();
/// assert_eq!(row.get(1).unwrap().value(), Value::String("b"));
/// // An empty record is not a row, but it counts.
/// assert_eq!(reader.next_row()?.unwrap().index(), 2);
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Reader<R> {
    tokenizer: Tokenizer<R>,
    budget: MemoryBudget,
    /// `Sheet1`, the one Sheet.
    sheets: [SheetInfo; 1],
    selected: bool,
    /// `next_row` gave the end of the input.
    done: bool,
    /// The default Style, the Style of every Cell.
    style: Style,
    row: RowBuffer,
    /// With Type Inference on, the forms it recognises; a field may then be
    /// a Value other than String.
    inference: Option<Forms>,
    /// The error that made the Reader unusable (spec §8.2).
    poisoned: Poison,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

impl<R: Read> LendRows for Reader<R> {
    fn next_row(&mut self) -> Result<Option<RowRef<'_>>> {
        Reader::next_row(self)
    }
}

impl<R> fmt::Debug for Reader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("csv::Reader")
            .field("selected", &self.selected)
            .field("done", &self.done)
            .field("poisoned", &self.poisoned.is_poisoned())
            .finish_non_exhaustive()
    }
}

impl<R> Reader<R> {
    /// The Style of a Cell: in a csv, always the default (spec §9.4).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for a [`StyleId`] of another Reader or of a
    /// Writer.
    pub fn style(&self, id: StyleId) -> Result<&Style> {
        self.row.check_owner(id)?;
        Ok(&self.style)
    }
}

impl<R: Read> Reader<R> {
    /// Opens the csv in `source`, which needs no [`Seek`](std::io::Seek),
    /// without recognising the format; the input is read from the first
    /// [`next_row`](Self::next_row).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for a Memory Budget below 1 MiB, invalid
    /// [`CsvOptions`](crate::CsvOptions), or a format other than csv
    /// declared in `options`.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like xlsx::Reader::open"
    )]
    pub fn open(source: R, options: ReadOptions) -> Result<Self> {
        let budget = MemoryBudget::new(options.common.memory_budget)?;
        let tokenizer = Tokenizer::new(source, &options.common.csv)?;
        Format::Csv.check_declared(options.common.format)?;
        Ok(Self {
            tokenizer,
            budget,
            sheets: [SheetInfo::new(
                "Sheet1".to_owned(),
                SheetVisibility::Visible,
            )],
            selected: false,
            done: false,
            style: Style::default(),
            row: RowBuffer::default(),
            inference: Forms::new(&options.common.csv),
            poisoned: Poison::default(),
            _not_sync: PhantomData,
        })
    }

    /// The one Sheet of a csv, `Sheet1`, visible (spec §9.4).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Reader.
    pub fn sheets(&mut self) -> Result<&[SheetInfo]> {
        self.poisoned.check()?;
        Ok(&self.sheets)
    }

    /// The index of the one Sheet, 0 (spec §6).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Reader.
    pub fn active_sheet(&mut self) -> Result<usize> {
        self.poisoned.check()?;
        Ok(0)
    }

    /// Chooses the one Sheet, by index 0 or by the name `Sheet1` in any
    /// case (spec §6). A csv is read once, without
    /// [`Seek`](std::io::Seek): choosing it again changes nothing, and the
    /// rows go on from where they were (spec §9.4).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for no such Sheet, or if an earlier error
    /// poisoned the Reader.
    pub fn select_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<usize> {
        self.poisoned.check()?;
        let index = find_sheet(&self.sheets, sheet.into())?;
        self.selected = true;
        Ok(index)
    }

    /// The next record with a non-empty field, lent until the next call;
    /// none after the last. Its index is that of the record, counting the
    /// empty records, and its Cells are its non-empty fields (spec §9.4).
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, or if an earlier
    ///   error poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] for an invalid byte or an enclosure never
    ///   closed;
    /// - [`ErrorKind::LimitExceeded`] for a non-empty field past row
    ///   4,294,967,296 or column 65,536, the indices of the API, which
    ///   poisons the Reader (spec §9.0);
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the record does not fit in
    ///   the Memory Budget;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn next_row(&mut self) -> Result<Option<RowRef<'_>>> {
        self.poisoned.check()?;
        if !self.selected {
            return Err(Error::no_selected_sheet("next_row"));
        }
        match self.read_row() {
            Ok(true) => Ok(Some(self.row.as_row())),
            Ok(false) => {
                self.done = true;
                Ok(None)
            }
            Err(error) => {
                // Spec §8.3: the error is in the one Sheet.
                let error = error.map_location(|location| {
                    let sheet = location.sheet().is_none().then(|| self.sheets[0].name());
                    match sheet {
                        Some(sheet) => location.with_sheet(sheet),
                        None => location,
                    }
                });
                // Spec §9.0: past the indices of the API, LimitExceeded
                // poisons too.
                if error.poisons() || error.kind() == ErrorKind::LimitExceeded {
                    self.poisoned.poison(&error);
                }
                Err(error)
            }
        }
    }

    /// The Document Properties: a csv has none, so all `None` (spec §9.4).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Reader.
    pub fn properties(&mut self) -> Result<DocumentProperties> {
        self.poisoned.check()?;
        Ok(DocumentProperties::default())
    }

    /// What the file holds and cellstream does not read: a csv has nothing
    /// (spec §6).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Reader.
    pub fn unread_contents(&mut self) -> Result<Vec<(UnreadContent, u64)>> {
        self.poisoned.check()?;
        Ok(Vec::new())
    }

    /// The column widths: a csv has none (spec §9.4).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before any `select_sheet`, or if an earlier
    /// error poisoned the Reader.
    pub fn column_widths(&mut self) -> Result<ColumnWidths> {
        self.poisoned.check()?;
        if !self.selected {
            return Err(Error::no_selected_sheet("column_widths"));
        }
        Ok(ColumnWidths::default())
    }

    /// The merged ranges: a csv has none (spec §9.4), but as in the other
    /// formats they come after the last row (spec §6).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    /// or if an earlier error poisoned the Reader.
    pub fn merged_ranges(&mut self) -> Result<&[CellRange]> {
        self.poisoned.check()?;
        if !self.selected {
            return Err(Error::no_selected_sheet("merged_ranges"));
        }
        if !self.done {
            return Err(Error::before_last_row("merged_ranges"));
        }
        Ok(&[])
    }

    /// The frozen panes, as rows and columns: a csv has none, but as in the
    /// other formats they come after the last row (spec §6).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    /// or if an earlier error poisoned the Reader.
    pub fn frozen_panes(&mut self) -> Result<(u32, u16)> {
        self.poisoned.check()?;
        if !self.selected {
            return Err(Error::no_selected_sheet("frozen_panes"));
        }
        if !self.done {
            return Err(Error::before_last_row("frozen_panes"));
        }
        Ok((0, 0))
    }

    /// The page orientation: a csv has none, but as in the other formats it
    /// comes after the last row (spec §6).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    /// or if an earlier error poisoned the Reader.
    pub fn page_orientation(&mut self) -> Result<Option<PageOrientation>> {
        self.poisoned.check()?;
        if !self.selected {
            return Err(Error::no_selected_sheet("page_orientation"));
        }
        if !self.done {
            return Err(Error::before_last_row("page_orientation"));
        }
        Ok(None)
    }

    /// The rows of the Sheet, owned: slower than
    /// [`next_row`](Self::next_row), without the Empty Cells at the end of a
    /// row and without the rows that have no Value (spec §6, §9.0).
    pub fn rows(&mut self) -> Rows<'_> {
        Rows::new(self)
    }

    /// Reads the next record with present Cells into the row buffer;
    /// `false` at the end of the input.
    fn read_row(&mut self) -> Result<bool> {
        loop {
            let Some(record) = self.tokenizer.next_record(&mut self.budget)? else {
                return Ok(false);
            };
            let Ok(index) = u32::try_from(record.index()) else {
                // Spec §9.0: the empty content past the indices is ignored.
                if record.fields().all(str::is_empty) {
                    continue;
                }
                // Spec §9.4 Q5: the physical line of the record.
                return Err(Error::new(
                    ErrorKind::LimitExceeded,
                    "a csv has a record past row 4,294,967,296, the last of the API",
                )
                .with_location(Location::default().with_line(record.line(0))));
            };
            self.row.start(index);
            for (column, field) in record.fields().enumerate() {
                // Spec §9.4: an empty field is Empty, not a present Cell;
                // §9.0: the empty content past the indices is ignored.
                if field.is_empty() {
                    continue;
                }
                let Ok(column) = u16::try_from(column) else {
                    // Spec §9.4 Q5: the record and the physical line of the
                    // field.
                    return Err(Error::new(
                        ErrorKind::LimitExceeded,
                        "a csv record has a field past column 65,536, the last of the API",
                    )
                    .with_location(
                        Location::default()
                            .with_row(index)
                            .with_line(record.line(column)),
                    ));
                };
                let value = match self.inference {
                    Some(forms) => infer(field, forms, &mut self.budget)?,
                    None => Value::String(field),
                };
                self.row
                    .push(column, value, StyleId::DEFAULT, None, &mut self.budget)?;
            }
            // Spec §9.4 Q9: a record without present Cells is not given.
            if !self.row.is_empty() {
                return Ok(true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ColumnWidths, CsvOptions, DocumentProperties, Format, ReadOptions, SheetInfo,
        SheetVisibility, Style, Value,
    };

    /// A row as (index, [(column, text)]).
    type Seen = (u32, Vec<(u16, String)>);

    /// The rows of `input`, read with `csv`.
    fn rows_with(input: &[u8], csv: CsvOptions) -> Result<Vec<Seen>> {
        let mut reader = Reader::open(input, ReadOptions::default().csv(csv))?;
        reader.select_sheet(0)?;
        let mut rows = Vec::new();
        while let Some(row) = reader.next_row()? {
            let cells = row
                .cells()
                .map(|(column, cell)| match cell.value() {
                    Value::String(text) => (column, text.to_owned()),
                    other => panic!("not a String: {other:?}"),
                })
                .collect();
            rows.push((row.index(), cells));
        }
        Ok(rows)
    }

    fn rows(input: &[u8]) -> Vec<Seen> {
        rows_with(input, CsvOptions::default()).unwrap()
    }

    fn cells(cells: &[(u16, &str)]) -> Vec<(u16, String)> {
        cells.iter().map(|&(c, t)| (c, t.to_owned())).collect()
    }

    // Spec §9.4 Q9: one visible Sheet, `Sheet1`, chosen as in the other
    // formats (§6: by index, or by name without case).
    #[test]
    fn a_csv_is_one_visible_sheet_named_sheet1() {
        let mut reader = Reader::open(&b"a\r\n"[..], ReadOptions::default()).unwrap();
        assert_eq!(
            reader.sheets().unwrap(),
            [SheetInfo::new(
                "Sheet1".to_owned(),
                SheetVisibility::Visible
            )]
        );
        assert_eq!(reader.select_sheet(1).unwrap_err().kind(), ErrorKind::Usage);
        assert_eq!(
            reader.select_sheet("Sheet2").unwrap_err().kind(),
            ErrorKind::Usage
        );
        reader.select_sheet("SHEET1").unwrap();
        reader.select_sheet(0).unwrap();
        assert_eq!(reader.next_row().unwrap().unwrap().index(), 0);
    }

    // Spec §6: next_row before select_sheet is a Usage error, which does not
    // poison.
    #[test]
    fn next_row_needs_select_sheet() {
        let mut reader = Reader::open(&b"a\r\n"[..], ReadOptions::default()).unwrap();
        assert_eq!(reader.next_row().unwrap_err().kind(), ErrorKind::Usage);
        reader.select_sheet(0).unwrap();
        assert!(reader.next_row().unwrap().is_some());
    }

    // Spec §9.4 Q9 (#343): the csv is read without Seek, so selecting the
    // one Sheet again changes nothing, also after reading rows or the end;
    // another Sheet is still a Usage error.
    #[test]
    fn select_sheet_again_changes_nothing() {
        let mut reader = Reader::open(&b"a\r\nb\r\n"[..], ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        assert!(reader.next_row().unwrap().is_some());
        reader.select_sheet("sheet1").unwrap();
        assert_eq!(reader.select_sheet(1).unwrap_err().kind(), ErrorKind::Usage);
        assert_eq!(reader.next_row().unwrap().unwrap().index(), 1);
        assert!(reader.next_row().unwrap().is_none());
        reader.select_sheet(0).unwrap();
        assert!(reader.next_row().unwrap().is_none());
        assert_eq!(reader.merged_ranges().unwrap(), &[]);
    }

    // Spec §9.4 Q9: no column widths and no merged ranges, the default
    // Style and no Document Properties; §6: widths and ranges after
    // select_sheet, ranges after the last row, as in the other formats.
    #[test]
    fn a_csv_has_no_widths_merges_styles_or_properties() {
        let mut reader = Reader::open(&b"a\r\n"[..], ReadOptions::default()).unwrap();
        assert_eq!(reader.properties().unwrap(), DocumentProperties::default());
        assert_eq!(reader.column_widths().unwrap_err().kind(), ErrorKind::Usage);
        assert_eq!(reader.merged_ranges().unwrap_err().kind(), ErrorKind::Usage);
        reader.select_sheet(0).unwrap();
        assert_eq!(reader.column_widths().unwrap(), ColumnWidths::default());
        assert_eq!(reader.merged_ranges().unwrap_err().kind(), ErrorKind::Usage);
        let style = reader
            .next_row()
            .unwrap()
            .unwrap()
            .cells()
            .next()
            .unwrap()
            .1
            .style();
        assert_eq!(*reader.style(style).unwrap(), Style::default());
        assert_eq!(reader.merged_ranges().unwrap_err().kind(), ErrorKind::Usage);
        assert!(reader.next_row().unwrap().is_none());
        assert_eq!(reader.merged_ranges().unwrap(), []);
    }

    // Spec §6: like xlsx::Reader::open, a declared format other than csv is
    // a Usage error; §9.4: so are invalid options.
    #[test]
    fn open_checks_the_format_and_the_options() {
        let open = |options| Reader::open(&b"a\r\n"[..], options).unwrap_err().kind();
        assert_eq!(
            open(ReadOptions::default().format(Format::Xlsx)),
            ErrorKind::Usage
        );
        assert_eq!(
            open(ReadOptions::default().csv(CsvOptions::default().delimiter('"'))),
            ErrorKind::Usage
        );
        assert_eq!(
            open(ReadOptions::default().memory_budget(1024)),
            ErrorKind::Usage
        );
        assert!(Reader::open(&b""[..], ReadOptions::default().format(Format::Csv)).is_ok());
    }

    // Spec §9.4: an enclosure never closed is Corrupt where it opened; §8.2:
    // Corrupt poisons the Reader.
    #[test]
    fn a_corrupt_csv_poisons_the_reader() {
        let mut reader = Reader::open(&b"a\r\n\"b\r\n"[..], ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        assert!(reader.next_row().unwrap().is_some());
        let error = reader.next_row().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().row(), Some(1));
        assert_eq!(reader.next_row().unwrap_err().kind(), ErrorKind::Usage);
        assert_eq!(reader.sheets().unwrap_err().kind(), ErrorKind::Usage);
    }

    // Spec §6: rows() gives owned rows and ends after an error; a csv needs
    // no Seek, so neither does its rows().
    #[test]
    fn rows_are_owned_and_end_after_an_error() {
        let mut reader = Reader::open(&b"a,b\r\n\r\nc\r\n\"d"[..], ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let rows: Vec<_> = reader.rows().collect();
        assert_eq!(rows.len(), 3);
        let first = rows[0].as_ref().unwrap();
        assert_eq!(first.index(), 0);
        assert_eq!(first.get(1).unwrap().value(), Value::String("b"));
        assert_eq!(rows[1].as_ref().unwrap().index(), 2);
        assert_eq!(rows[2].as_ref().unwrap_err().kind(), ErrorKind::Corrupt);
    }

    // Spec §9.4: an empty file is a Sheet without rows.
    #[test]
    fn an_empty_csv_has_no_rows() {
        assert_eq!(rows(b""), []);
    }

    // Spec §9.4: without Type Inference every field is a String.
    #[test]
    fn each_record_is_a_row_of_string_cells() {
        assert_eq!(
            rows(b"a,b\r\n1,2\r\n"),
            [
                (0, cells(&[(0, "a"), (1, "b")])),
                (1, cells(&[(0, "1"), (1, "2")])),
            ]
        );
    }

    // Spec §9.4 Q9: an empty field, with or without `""`, is Empty; a
    // record that is empty or only delimiters has no present Cell and is not
    // given, but counts for the indices.
    #[test]
    fn empty_fields_and_records_are_skipped_but_counted() {
        assert_eq!(
            rows(b"a,,\"\",b\r\n\r\n,,\r\n\"\"\r\nc\r\n"),
            [(0, cells(&[(0, "a"), (3, "b")])), (4, cells(&[(0, "c")]))]
        );
    }

    // Spec §9.0: the columns of csv stop at the indices of the API, 2^16;
    // the empty content past them is ignored.
    #[test]
    fn empty_fields_past_the_last_column_are_ignored() {
        let mut input = b"a".to_vec();
        input.extend(std::iter::repeat_n(b',', 70_000));
        input.extend(b"\r\nb\r\n");
        assert_eq!(
            rows(&input),
            [(0, cells(&[(0, "a")])), (1, cells(&[(0, "b")]))]
        );
    }

    // Spec §9.0: a csv past the indices of the API gives LimitExceeded and
    // poisons the Reader; §9.4 Q5 and §8.3: at the record, the physical
    // line of the field and the one Sheet, without a column past the API.
    #[test]
    fn a_field_past_the_last_column_is_beyond_the_limit() {
        let mut input = b"a\r\nb,\"x\ny\"".to_vec();
        input.extend(std::iter::repeat_n(b',', 65_535));
        input.extend(b"c\r\n");
        let mut reader = Reader::open(&input[..], ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        assert!(reader.next_row().unwrap().is_some());
        let error = reader.next_row().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        let location = error.location();
        assert_eq!(location.sheet(), Some("Sheet1"));
        assert_eq!(location.row(), Some(1));
        assert_eq!(location.column(), None);
        assert_eq!(location.line(), Some(2));
        assert_eq!(reader.next_row().unwrap_err().kind(), ErrorKind::Usage);
    }

    // Spec §9.0: the rows of csv stop at the indices of the API, 2^32; an
    // empty record past them is ignored, a record with a field is
    // LimitExceeded and poisons. 2^32 records cannot be built in a test:
    // the tokenizer starts at the last index.
    #[test]
    fn a_record_past_the_last_row_is_beyond_the_limit() {
        let input = b"a\r\n\r\n,\r\nb\r\n";
        let mut reader = Reader::open(&input[..], ReadOptions::default()).unwrap();
        reader.tokenizer.start_at(u64::from(u32::MAX));
        reader.select_sheet(0).unwrap();
        assert_eq!(reader.next_row().unwrap().unwrap().index(), u32::MAX);
        let error = reader.next_row().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert_eq!(error.location().row(), None);
        assert_eq!(error.location().line(), Some(3));
        assert_eq!(reader.next_row().unwrap_err().kind(), ErrorKind::Usage);

        let mut reader = Reader::open(&b"a\r\n\r\n"[..], ReadOptions::default()).unwrap();
        reader.tokenizer.start_at(u64::from(u32::MAX));
        reader.select_sheet(0).unwrap();
        assert!(reader.next_row().unwrap().is_some());
        assert!(reader.next_row().unwrap().is_none());
    }
}
