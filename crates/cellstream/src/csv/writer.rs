//! The csv writer: the rows of one Sheet as the records of a csv (spec
//! §9.4).

use std::fmt;
use std::io::{BufWriter, Write};
use std::ops::Range;

use super::Encoding;
use super::encoder::Encoder;
use super::text::{Field, Text};
use super::value::value_text;
use crate::error::{Error, ErrorKind, Location, Poison, Result};
use crate::memory::{Charge, MemoryBudget};
use crate::{CellInput, CellRange, Format, Style, StyleId, Value, WriteOptions};

/// A csv in Streaming Write: the rows of one Sheet as records, with the
/// methods of the facade [`Writer`](crate::Writer) (spec §9.4). Formulas
/// write their Cached Result; Styles, widths, merged Cells and Document
/// Properties are discarded.
///
/// # Examples
///
/// ```
/// use cellstream::{CellInput, WriteOptions, csv};
///
/// let mut writer = csv::Writer::create(Vec::new(), WriteOptions::default())?;
/// writer.start_sheet("Sheet1", &[])?;
/// writer.add_row(0, [(0, CellInput::new("a,b")), (1, CellInput::new(1.5))], None)?;
/// // The missing row 1 is an empty record, the missing column 0 an empty field.
/// writer.add_row(2, [(1, CellInput::new(true))], None)?;
/// assert_eq!(writer.finish()?, b"\"a,b\",1.5\r\n\r\n,TRUE\r\n");
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Writer<W: Write> {
    sink: BufWriter<W>,
    text: Text,
    encoder: Encoder,
    decimal_separator: char,
    /// The text of the row being written, reused.
    row: String,
    /// The bytes of the row being written, reused.
    bytes: Vec<u8>,
    /// The text of the Values of the row being written, one after the
    /// other, reused.
    values: String,
    /// Each field of the row being written, with where its text ends in
    /// `values`, reused.
    fields: Vec<Field<usize>>,
    /// The text of a Value other than a String, reused: a few bytes.
    scratch: String,
    /// The Memory Budget, which counts the buffers of the row before they
    /// grow, each with its charge (spec §10.1).
    budget: MemoryBudget,
    row_charge: Charge,
    bytes_charge: Charge,
    values_charge: Charge,
    fields_charge: Charge,
    /// The name of the one Sheet, once started.
    sheet: Option<String>,
    /// The last row written.
    last_row: Option<u32>,
    /// The error that made the Writer unusable (spec §8.2).
    poisoned: Poison,
    rename: Option<Rename<W>>,
}

/// The rename of the output over its destination at `finish`.
type Rename<W> = Box<dyn FnOnce(&W) -> Result<()> + Send>;

impl<W: Write> fmt::Debug for Writer<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("csv::Writer")
            .field("last_row", &self.last_row)
            .field("poisoned", &self.poisoned.is_poisoned())
            .finish_non_exhaustive()
    }
}

/// The empty records of the missing rows that the text of a row holds at
/// most; their bytes are written again for the others, so that a gap of
/// rows needs no buffer that grows with it (spec §10.1).
const EMPTIES_HELD: u32 = 4096;

/// The empty records of the missing rows before a record.
struct Empties {
    /// Where the ones held are in the text of the row.
    text: Range<usize>,
    /// How many the text holds.
    held: u32,
    /// How many there are.
    count: u32,
}

impl Empties {
    /// No missing rows, at `at` in the text of the row.
    fn none(at: usize) -> Self {
        Self {
            text: at..at,
            held: 0,
            count: 0,
        }
    }
}

/// The fields of a row with their text in `values`, where each field but
/// an empty one ends.
fn texts<'a>(
    fields: &'a [Field<usize>],
    values: &'a str,
) -> impl Iterator<Item = Field<&'a str>> + 'a {
    let mut start = 0;
    fields.iter().map(move |field| {
        field.map(|end| {
            let text = &values[start..end];
            start = end;
            text
        })
    })
}

impl<W: Write> Writer<W> {
    /// A Writer of a csv to `sink`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for a Memory Budget below 1 MiB, invalid
    /// [`CsvOptions`](crate::CsvOptions), or a format other than csv
    /// declared in `options`.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like xlsx::Writer::create"
    )]
    pub fn create(sink: W, options: WriteOptions) -> Result<Self> {
        let encoding = options.common.csv.write_encoding()?;
        Self::create_in(sink, &options, encoding)
    }

    /// [`create`](Self::create) with the [`CsvOptions`](crate::CsvOptions)
    /// already checked, which gave `encoding`.
    pub(crate) fn create_in(sink: W, options: &WriteOptions, encoding: Encoding) -> Result<Self> {
        let budget = MemoryBudget::new(options.common.memory_budget)?;
        Format::Csv.check_declared(options.common.format)?;
        Ok(Self {
            sink: BufWriter::new(sink),
            text: Text::new(&options.common.csv),
            encoder: Encoder::new(encoding, options.common.csv.bom),
            decimal_separator: options.common.csv.decimal_separator,
            row: String::new(),
            bytes: Vec::new(),
            values: String::new(),
            fields: Vec::new(),
            scratch: String::new(),
            budget,
            row_charge: Charge::default(),
            bytes_charge: Charge::default(),
            values_charge: Charge::default(),
            fields_charge: Charge::default(),
            sheet: None,
            last_row: None,
            poisoned: Poison::default(),
            rename: None,
        })
    }

    /// Renames the output over its destination at `finish`.
    pub(crate) fn with_rename(mut self, rename: Rename<W>) -> Self {
        self.rename = Some(rename);
        self
    }

    /// Runs `f`, unless the Writer is poisoned, and poisons it on an error
    /// that poisons (spec §8.2).
    fn guard<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.poisoned.check()?;
        let result = f(self);
        self.poisoned.record(result)
    }

    /// Accepts `style` without any validation and discards it: every
    /// Style gets the id of the default Style (spec §9.4, Q10).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Writer.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of the other Writers"
    )]
    pub fn add_style(&mut self, style: Style) -> Result<StyleId> {
        let _ = style;
        self.guard(|_| Ok(StyleId::DEFAULT))
    }

    /// Accepts `range` without any validation and discards it, also
    /// before [`start_sheet`](Self::start_sheet) (spec §9.4, Q10).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Writer.
    pub fn merge_cells(&mut self, range: CellRange) -> Result<()> {
        let _ = range;
        self.guard(|_| Ok(()))
    }

    /// Starts the one Sheet of the csv; its name and the widths of the
    /// columns are accepted without any validation and discarded (spec
    /// §9.4, Q10).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for a second Sheet, or if an earlier error
    /// poisoned the Writer.
    pub fn start_sheet(&mut self, name: &str, column_widths: &[(u16, f64)]) -> Result<()> {
        let _ = column_widths;
        self.guard(|this| {
            if this.sheet.is_some() {
                return Err(Error::new(
                    ErrorKind::Usage,
                    "a csv has one Sheet: start_sheet was already called",
                ));
            }
            this.sheet = Some(name.to_owned());
            Ok(())
        })
    }

    /// Writes row `row` (0-based) as a record, its Cells in strictly
    /// increasing columns: the rows missing before it become empty records,
    /// the missing columns empty fields (spec §9.4, Q10). A Formula
    /// writes its Cached Result; Styles, `row_style` included, are
    /// discarded.
    ///
    /// The row is checked whole before anything is written: on an error
    /// nothing of it is written.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] without a Sheet, for a row not after the previous
    /// one or columns not increasing; [`ErrorKind::InvalidValue`] for a
    /// Number that is not finite, an Error Value no File Format writes, or
    /// a character the encoding cannot represent or that would make the
    /// csv start with a BOM other than the one written; [`ErrorKind::Io`]
    /// if writing the sink fails.
    pub fn add_row<'a>(
        &mut self,
        row: u32,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
        row_style: Option<StyleId>,
    ) -> Result<()> {
        let _ = row_style;
        self.guard(|this| this.write_record(row, cells))
    }

    fn write_record<'a>(
        &mut self,
        row: u32,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
    ) -> Result<()> {
        let Some(sheet) = &self.sheet else {
            return Err(Error::no_sheet());
        };
        let location = Location::default().with_sheet(sheet).with_row(row);
        // Spec §9.4, Q10: the rows missing before this one, before the
        // first add_row too, are empty records.
        let missing = match self.last_row {
            Some(last) if row <= last => {
                return Err(Error::new(
                    ErrorKind::Usage,
                    "rows must be written in increasing order",
                )
                .with_location(location));
            }
            Some(last) => row - last - 1,
            None => row,
        };
        // The text of every Value one after the other, and where each field
        // ends in it; a missing column is an empty field. Both are counted
        // before they grow, so that the row stops at the Cell past the
        // Memory Budget (spec §10.1).
        let budget = &mut self.budget;
        let values = &mut self.values;
        let fields = &mut self.fields;
        values.clear();
        fields.clear();
        for (column, input) in cells {
            let at = |e: Error| e.with_location(location.clone().with_column(column));
            if usize::from(column) < fields.len() {
                return Err(at(Error::new(
                    ErrorKind::Usage,
                    "columns must increase within a row",
                )));
            }
            while fields.len() < usize::from(column) {
                self.fields_charge
                    .push(fields, Field::Empty, budget)
                    .map_err(at)?;
            }
            let text = match &input.value {
                Value::String(text) => text,
                value => {
                    self.scratch.clear();
                    value_text(value, self.decimal_separator, &mut self.scratch).map_err(at)?;
                    self.scratch.as_str()
                }
            };
            self.values_charge
                .push_str(values, text, budget)
                .map_err(at)?;
            let field = match input.value {
                Value::Empty => Field::Empty,
                Value::String(_) => Field::String(values.len()),
                _ => Field::Other(values.len()),
            };
            self.fields_charge.push(fields, field, budget).map_err(at)?;
        }
        self.row.clear();
        let first = self.last_row.is_none();
        let text = &self.text;
        let in_row = |e: Error| e.with_location(location.clone());
        let mut push = |piece: &str| {
            self.row_charge
                .push_str(&mut self.row, piece, &mut self.budget)
        };
        if first {
            text.sep_line(&mut push).map_err(in_row)?;
        }
        // The text holds EMPTIES_HELD empty records at most, and their bytes
        // are written again for the others (spec §10.1).
        let start = self.row.len();
        let held = missing.min(EMPTIES_HELD);
        let mut push = |piece: &str| {
            self.row_charge
                .push_str(&mut self.row, piece, &mut self.budget)
        };
        for _ in 0..held {
            text.record([], &mut push).map_err(in_row)?;
        }
        let empties = Empties {
            text: start..self.row.len(),
            held,
            count: missing,
        };
        let fields = texts(&self.fields, &self.values);
        let mut push = |piece: &str| {
            self.row_charge
                .push_str(&mut self.row, piece, &mut self.budget)
        };
        if first && missing == 0 {
            text.first_record(fields, &mut push).map_err(in_row)?;
        } else {
            text.record(fields, &mut push).map_err(in_row)?;
        }
        self.emit(&empties)
            .map_err(|e| self.locate_in_row(e, location))?;
        self.last_row = Some(row);
        Ok(())
    }

    /// `error` of the row at `location`, and an `InvalidValue` of the
    /// encoding at the column of its first field with a character the
    /// encoding cannot write; a start of the csv that reads as another BOM
    /// names no column (spec §8.3, §9.4).
    fn locate_in_row(&self, error: Error, location: Location) -> Error {
        if error.kind() == ErrorKind::InvalidValue {
            for (column, field) in texts(&self.fields, &self.values).enumerate() {
                if let Field::String(text) | Field::Other(text) = field
                    && let Err(error) = self.encoder.check(text)
                    && let Ok(column) = u16::try_from(column)
                {
                    return error.with_location(location.with_column(column));
                }
            }
        }
        error.with_location(location)
    }

    /// Writes the text in `row` to the sink in the encoding, after the BOM
    /// if nothing was written yet, with all the `empties`; on an error of
    /// the encoding nothing is written and the Writer is as before, on one
    /// of the sink or of the Memory Budget the Writer is poisoned.
    fn emit(&mut self, empties: &Empties) -> Result<()> {
        self.bytes.clear();
        let bom = if self.last_row.is_none() {
            self.encoder.bom()
        } else {
            &[]
        };
        // The text before, of and after the empty records held, encoded one
        // piece at a time to know where they are in the bytes: the bytes
        // are counted before they are written, and the text the encoding
        // reads back while it is held (spec §10.1).
        let pieces = [
            0..empties.text.start,
            empties.text.clone(),
            empties.text.end..self.row.len(),
        ];
        let need = pieces.iter().fold(bom.len(), |need, piece| {
            need.saturating_add(self.encoder.max_len(&self.row[piece.clone()]))
        });
        self.bytes_charge
            .reserve(&mut self.bytes, need, &mut self.budget)?;
        let mut reread = Charge::default();
        reread.add(&mut self.budget, self.encoder.reread_len(&self.row))?;
        self.bytes.extend_from_slice(bom);
        let before = self.encoder.clone();
        let mut ends = [0; 3];
        for (end, piece) in ends.iter_mut().zip(pieces) {
            if let Err(error) = self.encoder.encode(&self.row[piece], &mut self.bytes) {
                self.encoder = before;
                reread.clear(&mut self.budget);
                return Err(error);
            }
            *end = self.bytes.len();
        }
        reread.clear(&mut self.budget);
        let held = &self.bytes[ends[0]..ends[1]];
        let more = empties.count - empties.held;
        // The text holds all the empty records, or EMPTIES_HELD of them.
        debug_assert!(more == 0 || empties.held == EMPTIES_HELD);
        let write = |sink: &mut BufWriter<W>| -> std::io::Result<()> {
            sink.write_all(&self.bytes[..ends[1]])?;
            if more > 0 {
                let one = held.len() / usize::try_from(empties.held).unwrap_or(1);
                for _ in 0..more / empties.held {
                    sink.write_all(held)?;
                }
                let rest = usize::try_from(more % empties.held).unwrap_or(0);
                sink.write_all(&held[..rest * one])?;
            }
            sink.write_all(&self.bytes[ends[1]..])
        };
        write(&mut self.sink).map_err(|e| Error::io("cannot write the output", e))
    }

    /// Completes the csv and returns the sink: without rows, the BOM and the
    /// `sep=` line only.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Writer;
    /// [`ErrorKind::Io`] if writing the sink fails.
    pub fn finish(mut self) -> Result<W> {
        self.poisoned.check()?;
        if self.last_row.is_none() {
            self.row.clear();
            let mut push = |piece: &str| {
                self.row_charge
                    .push_str(&mut self.row, piece, &mut self.budget)
            };
            self.text.sep_line(&mut push)?;
            self.emit(&Empties::none(self.row.len()))?;
        }
        let sink = self
            .sink
            .into_inner()
            .map_err(|e| Error::io("cannot write the output", e.into_error()))?;
        if let Some(rename) = self.rename {
            rename(&sink)?;
        }
        Ok(sink)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvOptions;

    /// The bytes of the csv of `rows` written with `options`, in one Sheet.
    fn written(options: WriteOptions, rows: &[(u32, &[(u16, Value<'_>)])]) -> Vec<u8> {
        let mut writer = Writer::create(Vec::new(), options).unwrap();
        writer.start_sheet("Sheet1", &[]).unwrap();
        for (row, cells) in rows {
            let cells = cells
                .iter()
                .map(|(column, value)| (*column, CellInput::new(value.clone())));
            writer.add_row(*row, cells, None).unwrap();
        }
        writer.finish().unwrap()
    }

    // Spec §9.4, Q10: a row is a record of its Cells, ended by `lineEnding`
    // (CRLF by default) even when it is the last.
    #[test]
    fn a_row_is_a_record() {
        let csv = written(
            WriteOptions::default(),
            &[(0, &[(0, Value::String("a")), (1, Value::Number(1.5))])],
        );
        assert_eq!(csv, b"a,1.5\r\n");
    }

    // Spec §9.4, Q10: missing rows are empty records, missing columns empty
    // fields, and no row is filled up to the widest one.
    #[test]
    fn missing_rows_and_columns_are_empty() {
        let csv = written(
            WriteOptions::default(),
            &[
                (0, &[(0, Value::String("a")), (2, Value::String("c"))]),
                (3, &[(1, Value::String("x")), (3, Value::Empty)]),
                (4, &[(0, Value::String("z"))]),
            ],
        );
        assert_eq!(csv, b"a,,c\r\n\r\n\r\n,x,,\r\nz\r\n");
    }

    // Spec §9.4, §8.2: a rejected row writes nothing, is recoverable and
    // does not count for the first record of the file, whose first field
    // `ID` goes between enclosures.
    #[test]
    fn a_rejected_row_writes_nothing() {
        let options = WriteOptions::default().csv(CsvOptions::default().encoding("windows-1252"));
        let mut writer = Writer::create(Vec::new(), options).unwrap();
        writer.start_sheet("Sheet1", &[]).unwrap();
        let nan = [(0, CellInput::new("ID")), (1, CellInput::new(f64::NAN))];
        let error = writer.add_row(0, nan, None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert_eq!(error.location().column(), Some(1));
        // Spec §8.3: a character the encoding cannot write names its Cell.
        let kana = [
            (0, CellInput::new("ID")),
            (2, CellInput::new(1.0)),
            (3, CellInput::new("ア")),
        ];
        let error = writer.add_row(0, kana, None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        let location = error.location();
        assert_eq!(
            (location.sheet(), location.row(), location.column()),
            (Some("Sheet1"), Some(0), Some(3))
        );
        writer
            .add_row(0, [(0, CellInput::new("ID"))], None)
            .unwrap();
        writer
            .add_row(1, [(0, CellInput::new("ID"))], None)
            .unwrap();
        assert_eq!(writer.finish().unwrap(), b"\"ID\"\r\nID\r\n");
    }

    // Spec §8.2, §9.4: a rejected row after missing rows writes nothing,
    // and the start of the file stays as before: a first row that would
    // read as the BOM of UTF-8 is still InvalidValue.
    #[test]
    fn a_rejected_row_after_missing_rows_writes_nothing() {
        let options = WriteOptions::default().csv(CsvOptions::default().encoding("windows-1252"));
        let mut writer = Writer::create(Vec::new(), options).unwrap();
        writer.start_sheet("Sheet1", &[]).unwrap();
        for row in [3, 5000] {
            let error = writer.add_row(row, [(0, CellInput::new("ア"))], None);
            assert_eq!(error.unwrap_err().kind(), ErrorKind::InvalidValue);
        }
        let bom = [(0, CellInput::new("ï»¿x"))];
        let error = writer.add_row(0, bom, None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        // Spec §9.4: the start of the csv names the row only.
        assert_eq!(
            (error.location().row(), error.location().column()),
            (Some(0), None)
        );
        writer.add_row(1, [(0, CellInput::new("a"))], None).unwrap();
        assert_eq!(writer.finish().unwrap(), b"\r\na\r\n");
    }

    // Spec §9.4, §6: a row before the Sheet, a second Sheet, and rows or
    // columns out of order are a recoverable Usage that writes nothing.
    #[test]
    fn misuse_is_usage() {
        let mut writer = Writer::create(Vec::new(), WriteOptions::default()).unwrap();
        let usage = |result: Result<()>| assert_eq!(result.unwrap_err().kind(), ErrorKind::Usage);
        usage(writer.add_row(0, [(0, CellInput::new("a"))], None));
        writer.start_sheet("Sheet1", &[]).unwrap();
        usage(writer.start_sheet("Sheet2", &[]));
        writer.add_row(1, [(0, CellInput::new("a"))], None).unwrap();
        usage(writer.add_row(1, [(0, CellInput::new("b"))], None));
        usage(writer.add_row(0, [(0, CellInput::new("b"))], None));
        let columns = [(1, CellInput::new("b")), (1, CellInput::new("c"))];
        usage(writer.add_row(2, columns, None));
        writer.add_row(2, [(0, CellInput::new("d"))], None).unwrap();
        assert_eq!(writer.finish().unwrap(), b"\r\na\r\nd\r\n");
    }

    // Spec §9.4, Q10: the BOM, then the `sep=` line, then the records; a
    // csv without rows has only those, also without a Sheet (§6).
    #[test]
    fn the_bom_and_the_sep_line_come_first() {
        let csv = CsvOptions::default()
            .delimiter(';')
            .bom(true)
            .sep_line(true);
        let options = || WriteOptions::default().csv(csv.clone());
        let writer = Writer::create(Vec::new(), options()).unwrap();
        assert_eq!(writer.finish().unwrap(), b"\xEF\xBB\xBFsep=;\r\n");
        let rows: &[(u32, &[(u16, Value<'_>)])] = &[(0, &[(0, Value::String("ID"))])];
        assert_eq!(written(options(), rows), b"\xEF\xBB\xBFsep=;\r\n\"ID\"\r\n");
        let utf_16 = CsvOptions::default().encoding("utf-16le").bom(true);
        let rows: &[(u32, &[(u16, Value<'_>)])] = &[(1, &[(0, Value::String("a"))])];
        assert_eq!(
            written(WriteOptions::default().csv(utf_16), rows),
            b"\xFF\xFE\r\0\n\0a\0\r\0\n\0"
        );
    }

    // Spec §9.4, Q10: Formulas, Styles, widths and merged Cells are
    // discarded without any validation, and the Cached Result is written;
    // `escapeFormulas` protects a String Cached Result, never a Number.
    #[test]
    fn what_a_csv_cannot_hold_is_discarded() {
        let options = WriteOptions::default().csv(CsvOptions::default().escape_formulas(true));
        let mut writer = Writer::create(Vec::new(), options).unwrap();
        let mut style = Style::default();
        style.font.size = Some(-1.0);
        let id = writer.add_style(style).unwrap();
        writer
            .merge_cells(CellRange::new(0, 0, 0, 0).unwrap())
            .unwrap();
        writer
            .start_sheet("bad/name?", &[(3, f64::NAN), (3, -1.0)])
            .unwrap();
        writer
            .merge_cells(CellRange::new(0, 0, 1, 1).unwrap())
            .unwrap();
        let cells = [
            (0, CellInput::new("-x").with_formula("not a formula")),
            (1, CellInput::new(-2.0).with_formula("=-2").with_style(id)),
            (2, CellInput::new(Value::Empty).with_formula("=A1")),
        ];
        writer
            .add_row(0, cells, Some(StyleId::from_test(99)))
            .unwrap();
        writer
            .merge_cells(CellRange::new(0, 0, 1, 1).unwrap())
            .unwrap();
        assert_eq!(writer.finish().unwrap(), b"'-x,-2,\r\n");
    }

    /// A sink whose every write fails.
    #[derive(Debug)]
    struct Broken;

    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("broken"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    // Spec §8.2: an Io error poisons the Writer; every later call is Usage.
    #[test]
    fn an_io_error_poisons() {
        let mut writer = Writer::create(Broken, WriteOptions::default()).unwrap();
        writer.start_sheet("Sheet1", &[]).unwrap();
        let long = "a".repeat(100_000);
        let error = writer.add_row(0, [(0, CellInput::new(long.as_str()))], None);
        assert_eq!(error.unwrap_err().kind(), ErrorKind::Io);
        let error = writer.add_row(1, [(0, CellInput::new("b"))], None);
        assert_eq!(error.unwrap_err().kind(), ErrorKind::Usage);
        assert_eq!(writer.finish().unwrap_err().kind(), ErrorKind::Usage);

        let mut writer = Writer::create(Broken, WriteOptions::default()).unwrap();
        writer.start_sheet("Sheet1", &[]).unwrap();
        writer.add_row(0, [(0, CellInput::new("b"))], None).unwrap();
        assert_eq!(writer.finish().unwrap_err().kind(), ErrorKind::Io);
    }

    // Spec §6, §10: another format declared, or a Memory Budget below
    // 1 MiB, is Usage.
    #[test]
    fn create_checks_the_options() {
        let usage = |options: WriteOptions| {
            let error = Writer::create(Vec::new(), options).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage);
        };
        usage(WriteOptions::default().format(Format::Xlsx));
        usage(WriteOptions::default().memory_budget(1024));
        assert!(Writer::create(Vec::new(), WriteOptions::default().format(Format::Csv)).is_ok());
    }
}
