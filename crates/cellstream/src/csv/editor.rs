//! Editing of csv (spec §9.6, ADR 0006): the records that no change touches
//! are copied byte for byte, and in a changed one only the changed fields are
//! written again.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::marker::PhantomData;
use std::ops::RangeInclusive;
use std::path::Path;

use super::encoder::Encoder;
use super::text::{Text, looks_like_formula};
use super::tokenizer::{Record, Tokenizer};
use super::value::value_text;
use super::{Encoding, bom_of};
use crate::editor::OpenedPath;
use crate::error::Poison;
use crate::memory::{Charge, MemoryBudget};
use crate::options::{CsvOptions, LineEnding};
use crate::output::SiblingFile;
use crate::reader::find_sheet;
use crate::temp::{TempDir, TempFile};
use crate::xlsx::append::BUFFER;
use crate::{
    CellInput, CellRange, DocumentProperties, EditOptions, Error, ErrorKind, Format, Location,
    Result, SaveOptions, SheetInfo, SheetOptions, SheetSelector, SheetVisibility, Style, StyleId,
};

/// The bytes of one changed field in the Memory Budget, besides its text.
const CHANGE_ESTIMATE: usize = 2 * size_of::<((u32, u16), String)>();

/// The changed fields of a row, by column: the text of each, without quoting.
type Fields = BTreeMap<u16, String>;

/// The changed fields of the file, by row and column: one map, as a map for
/// each row would hold a node of hundreds of bytes for one field.
type Changes = BTreeMap<(u32, u16), String>;

/// The rows added at the end, which wait in a temporary file as a csv of
/// their own, after a BOM so that none of theirs is taken for it.
struct NewRows {
    file: BufWriter<TempFile>,
    count: u64,
}

/// The options of the csv of [`NewRows`].
fn spool_options() -> CsvOptions {
    CsvOptions::default().delimiter(',')
}

/// Editing of an existing csv: what no change touches is saved byte for byte,
/// also its quoting, its line ends, its BOM and its `sep=` line.
///
/// The fields are written as [`csv::Writer`](crate::csv::Writer) writes them,
/// with the options of [`EditOptions::csv`], in the encoding of the file. A
/// csv has no Styles: they are accepted and discarded.
///
/// # Examples
///
/// ```
/// use std::io::Cursor;
///
/// use cellstream::{CellInput, EditOptions, SaveOptions, csv};
///
/// let file = Cursor::new(&b"\"a\",b\r\n1,2\r\n"[..]);
/// let mut editor = csv::Editor::open(file, EditOptions::default())?;
/// editor.set_cell(1, 1, CellInput::new(3.0))?;
/// editor.append_row([(0, CellInput::new("c"))])?;
/// let saved = editor.save(Vec::new(), SaveOptions::default())?;
/// assert_eq!(saved, b"\"a\",b\r\n1,3\r\nc\r\n");
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Editor<R> {
    source: R,
    /// Where the csv starts in the source.
    origin: u64,
    options: CsvOptions,
    budget: MemoryBudget,
    /// That of the BOM of the file, or else the one of the options.
    encoding: Encoding,
    /// The bytes of the BOM of the file, 0 without one.
    bom_len: usize,
    sheets: [SheetInfo; 1],
    changes: Changes,
    charge: Charge,
    added: Option<NewRows>,
    temp: TempDir,
    /// An error of the temporary file of the added rows, which are then lost.
    poisoned: Poison,
    /// The path the file was opened from, `None` for a source.
    opened: Option<OpenedPath>,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

impl<R> fmt::Debug for Editor<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("csv::Editor").finish_non_exhaustive()
    }
}

/// `error` of reading or writing a file.
fn io_error(what: &'static str) -> impl Fn(io::Error) -> Error {
    move |error| Error::carried_by(&error).unwrap_or_else(|| Error::io(what, error))
}

fn cannot_read(error: io::Error) -> Error {
    io_error("cannot read the source")(error)
}

fn cannot_write(error: io::Error) -> Error {
    io_error("cannot write the output")(error)
}

/// What `save` needs to write the fields of the file.
struct Output<W> {
    out: W,
    text: Text,
    delimiter: char,
    encoder: Encoder,
    /// The bytes of the end of a new line.
    ending: Vec<u8>,
    /// A line feed, and a carriage return, in the encoding.
    lf: Vec<u8>,
    cr: Vec<u8>,
    /// An empty field between its two enclosures.
    empty: Vec<u8>,
    /// The bytes of one delimiter or line end character.
    unit: usize,
    /// The file has no BOM.
    no_bom: bool,
    /// The output ends with a CR, which an LF would join.
    after_cr: bool,
    /// The output ends in another character set of ISO-2022-JP than ASCII.
    shifted: bool,
    /// The record being written, and the text of one of its fields, reused.
    record: Vec<u8>,
    field: String,
    field_charge: Charge,
    record_charge: Charge,
}

impl<W: Write> Output<W> {
    /// The output of the fields of a file with a BOM, in `encoding`.
    fn new(out: W, options: &CsvOptions, ending: LineEnding, encoding: Encoding) -> Result<Self> {
        let mut encoder = Encoder::new(encoding, false);
        let mut bytes_of = |text: &str| -> Result<Vec<u8>> {
            let mut bytes = Vec::new();
            encoder.encode(text, &mut bytes)?;
            Ok(bytes)
        };
        Ok(Self {
            out,
            text: Text::new(options),
            delimiter: options.delimiter_or_comma(),
            ending: bytes_of(ending.as_str())?,
            lf: bytes_of(LineEnding::Lf.as_str())?,
            cr: bytes_of(LineEnding::Cr.as_str())?,
            unit: bytes_of("\n")?.len(),
            empty: bytes_of(&String::from_iter([options.enclosure; 2]))?,
            encoder: past_start(encoding)?,
            no_bom: false,
            after_cr: false,
            shifted: false,
            record: Vec::new(),
            field: String::new(),
            field_charge: Charge::default(),
            record_charge: Charge::default(),
        })
    }

    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        if !bytes.is_empty() {
            self.after_cr = bytes.ends_with(&self.cr);
        }
        self.out.write_all(bytes).map_err(cannot_write)
    }

    /// Appends to the record the field of `text`; `first` for the first field
    /// of the file.
    fn push_field(&mut self, text: &str, first: bool, budget: &mut MemoryBudget) -> Result<()> {
        self.field.clear();
        let field = &mut self.field;
        let mut push = self.field_charge.pusher(field, budget);
        self.text.field("", text, first, &mut push)?;
        drop(push);
        // The bytes, and the text that the encoding reads back, are counted
        // before they are written (spec §10.1).
        let need = self.encoder.max_len(&self.field);
        self.record_charge.reserve(&mut self.record, need, budget)?;
        let mut reread = Charge::default();
        reread.add(budget, self.encoder.reread_len(&self.field))?;
        let encoded = self.encoder.encode(&self.field, &mut self.record);
        reread.clear(budget);
        encoded
    }

    /// Appends to the record `text` as it is, without quoting.
    fn push_raw(&mut self, text: &str, budget: &mut MemoryBudget) -> Result<()> {
        let need = self.encoder.max_len(text);
        self.record_charge.reserve(&mut self.record, need, budget)?;
        self.encoder.encode(text, &mut self.record)
    }

    /// Appends to the record `bytes` of the file.
    fn copy(&mut self, bytes: &[u8], budget: &mut MemoryBudget) -> Result<()> {
        self.record_charge
            .reserve(&mut self.record, bytes.len(), budget)?;
        self.record.extend_from_slice(bytes);
        Ok(())
    }

    /// Goes back to ASCII, before anything is added to a shifted output.
    fn unshift(&mut self) {
        if std::mem::take(&mut self.shifted) {
            self.record.extend_from_slice(b"\x1B(B");
        }
    }

    /// Writes the record and `end`, its line end; an empty record that an
    /// `end` of LF would join to a CR before it is `""`.
    fn end_record(&mut self, end: &[u8]) -> Result<()> {
        if self.record.is_empty() && self.after_cr && end == self.lf {
            self.record.extend_from_slice(&self.empty);
        }
        let record = std::mem::take(&mut self.record);
        self.write(&record)?;
        self.record = record;
        self.record.clear();
        self.write(end)
    }
}

impl<R: Read + Seek> Editor<R> {
    /// Opens the csv in `source`, from where it is, to change it. Nothing but
    /// its BOM is read before [`save`](Self::save).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for a Memory Budget below 1 MiB, invalid
    /// [`CsvOptions`], or a format other than csv declared in `options`, and
    /// [`ErrorKind::Io`] if reading the source fails.
    pub fn open(mut source: R, options: EditOptions) -> Result<Self> {
        let budget = MemoryBudget::new(options.common.memory_budget)?;
        Format::Csv.check_declared(options.common.format)?;
        let temp = options.common.temp_dir(true);
        let csv = options.common.csv;
        let declared = csv.read_encoding()?;
        let origin = source.stream_position().map_err(cannot_read)?;
        let mut head = Vec::with_capacity(4);
        let read = (&mut source).take(4).read_to_end(&mut head);
        read.map_err(cannot_read)?;
        let (encoding, bom_len) = bom_of(&head).unwrap_or((declared, 0));
        Ok(Self {
            source,
            origin,
            options: csv,
            budget,
            encoding,
            bom_len,
            sheets: [SheetInfo::new(
                "Sheet1".to_owned(),
                SheetVisibility::Visible,
            )],
            changes: BTreeMap::new(),
            charge: Charge::default(),
            added: None,
            temp,
            poisoned: Poison::default(),
            opened: None,
            _not_sync: PhantomData,
        })
    }

    /// The one Sheet of a csv, `Sheet1`, visible (spec §9.4).
    pub fn sheets(&self) -> &[SheetInfo] {
        &self.sheets
    }

    /// Chooses the one Sheet, by index 0 or by the name `Sheet1` in any case.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for no such Sheet.
    pub fn select_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<usize> {
        find_sheet(&self.sheets, sheet.into())
    }

    /// Refused: a csv has one Sheet.
    ///
    /// # Errors
    ///
    /// Always [`ErrorKind::Usage`].
    pub fn add_sheet(&mut self, name: &str, options: SheetOptions<'_>) -> Result<usize> {
        let _ = (name, options);
        self.poisoned.check()?;
        Err(Error::new(
            ErrorKind::Usage,
            "a csv has one Sheet: no other one can be added",
        ))
    }

    /// Accepts `new_name` without any validation and discards it, as
    /// [`csv::Writer`](crate::csv::Writer) does: the Sheet stays `Sheet1`
    /// (spec §9.6).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for no such Sheet, or if an earlier error poisoned
    /// the Editor.
    pub fn rename_sheet<'a>(
        &mut self,
        sheet: impl Into<SheetSelector<'a>>,
        new_name: &str,
    ) -> Result<()> {
        let _ = new_name;
        self.poisoned.check()?;
        find_sheet(&self.sheets, sheet.into()).map(drop)
    }

    /// Refused: a csv has one Sheet, which stays.
    ///
    /// # Errors
    ///
    /// Always [`ErrorKind::Usage`].
    pub fn remove_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<()> {
        self.poisoned.check()?;
        find_sheet(&self.sheets, sheet.into())?;
        Err(Error::new(
            ErrorKind::Usage,
            "a csv has one Sheet, which cannot be removed",
        ))
    }

    /// Accepts `widths` without any validation and discards them: a csv has no
    /// column widths.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Editor.
    pub fn set_column_widths(&mut self, widths: &[(u16, Option<f64>)]) -> Result<()> {
        let _ = widths;
        self.poisoned.check()
    }

    /// Accepts `width` without any validation and discards it: a csv has no
    /// column widths.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Editor.
    pub fn set_default_column_width(&mut self, width: Option<f64>) -> Result<()> {
        let _ = width;
        self.poisoned.check()
    }

    /// Accepts `range` without any validation and discards it: a csv has no
    /// merged Cells.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Editor.
    pub fn merge_cells(&mut self, range: CellRange) -> Result<()> {
        let _ = range;
        self.poisoned.check()
    }

    /// Accepts `range` and discards it: a csv has no merged Cells.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Editor.
    pub fn unmerge_cells(&mut self, range: CellRange) -> Result<()> {
        let _ = range;
        self.poisoned.check()
    }

    /// Accepts `properties` without any validation and discards them: a csv
    /// has no Document Properties.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Editor.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like the other Editors"
    )]
    pub fn set_properties(&mut self, properties: DocumentProperties) -> Result<()> {
        let _ = properties;
        self.poisoned.check()
    }

    /// Does nothing: a csv has no Document Properties.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Editor.
    pub fn clear_properties(&mut self) -> Result<()> {
        self.poisoned.check()
    }

    /// Changes the field at `row` and `column`, 0-based; the rows and the
    /// columns before it that are not there are made, empty.
    /// [`Value::Empty`](crate::Value::Empty) empties the field and leaves the
    /// delimiters, and makes nothing. Changes come in any order, and on a
    /// Cell the last one counts.
    ///
    /// A Formula writes its Cached Result. Its Style, its array kind and its
    /// array range are discarded.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::InvalidValue`] for a Number that is not finite, an
    ///   Error Value no File Format writes, or a character that the encoding
    ///   of the file cannot hold;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the changes do not fit.
    ///
    /// [`save`](Self::save) gives [`ErrorKind::InvalidValue`] for a first
    /// field that would make a file without a BOM start as one.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like Writer::add_row"
    )]
    pub fn set_cell(&mut self, row: u32, column: u16, cell: CellInput<'_>) -> Result<()> {
        self.poisoned.check()?;
        let at = Location::default().with_sheet("Sheet1");
        let at = at.with_row(row).with_column(column);
        let text = self
            .field_text(&cell)
            .map_err(|error| error.with_location(at.clone()))?;
        self.charge
            .add(&mut self.budget, CHANGE_ESTIMATE + text.len())
            .map_err(|error| error.with_location(at))?;
        if let Some(old) = self.changes.insert((row, column), text) {
            self.charge
                .give_back(&mut self.budget, CHANGE_ESTIMATE + old.len());
        }
        Ok(())
    }

    /// The text of the field of `cell`, checked: `escapeFormulas` is already
    /// in it.
    fn field_text(&self, cell: &CellInput<'_>) -> Result<String> {
        let mut text = String::new();
        if let Some(string) = cell.value.text() {
            if self.options.escape_formulas && looks_like_formula(string) {
                text.push('\'');
            }
            text.push_str(string);
        } else {
            value_text(&cell.value, self.options.decimal_separator, &mut text)?;
        }
        Encoder::new(self.encoding, false).check(&text)?;
        Ok(text)
    }

    /// Adds a row of `cells`, by strictly increasing 0-based column, after
    /// the last row with a field that is not empty once every other change is
    /// made; the empty rows after it are filled first. Without Cells it
    /// leaves a blank row. The rows wait in a temporary file.
    ///
    /// # Errors
    ///
    /// Those of [`set_cell`](Self::set_cell), and then no Cell of the row is
    /// added; the location has the column and no row. Besides,
    /// [`ErrorKind::Usage`] for columns that do not increase, and
    /// [`ErrorKind::Io`] if the temporary file fails: the Editor cannot be
    /// used any more.
    pub fn append_row<'a>(
        &mut self,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
    ) -> Result<()> {
        self.poisoned.check()?;
        let mut charge = Charge::default();
        let row = self.row_record(cells, &mut charge);
        let added = row.and_then(|row| {
            let rows = match &mut self.added {
                Some(rows) => rows,
                none => {
                    self.charge.add(&mut self.budget, BUFFER)?;
                    let mut file = BufWriter::new(self.poisoned.record(self.temp.file())?);
                    let written = file.write_all("\u{FEFF}".as_bytes());
                    self.poisoned
                        .record(written.map_err(io_error("cannot write a temporary file")))?;
                    none.insert(NewRows { file, count: 0 })
                }
            };
            let written = rows.file.write_all(row.as_bytes());
            self.poisoned
                .record(written.map_err(io_error("cannot write a temporary file")))?;
            rows.count += 1;
            Ok(())
        });
        charge.clear(&mut self.budget);
        added
    }

    /// The record of the csv of [`NewRows`] of a row of `cells`.
    fn row_record<'a>(
        &mut self,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
        charge: &mut Charge,
    ) -> Result<String> {
        let at = Location::default().with_sheet("Sheet1");
        let mut row = String::new();
        let spool = Text::new(&spool_options());
        let mut next = 0_usize;
        for (column, cell) in cells {
            let at = at.clone().with_column(column);
            if usize::from(column) < next {
                return Err(Error::columns_out_of_order().with_location(at));
            }
            let text = self.field_text(&cell);
            let text = text.map_err(|error| error.with_location(at.clone()))?;
            let mut push = charge.pusher(&mut row, &mut self.budget);
            // The delimiters up to the column, the first one not before the
            // field 0.
            for _ in next.max(1)..=usize::from(column) {
                push(",").map_err(|error| error.with_location(at.clone()))?;
            }
            spool
                .field("", &text, false, &mut push)
                .map_err(|error| error.with_location(at))?;
            next = usize::from(column) + 1;
        }
        let mut push = charge.pusher(&mut row, &mut self.budget);
        push("\r\n")?;
        drop(push);
        Ok(row)
    }

    /// Accepts `style` without any validation and discards it: a csv has no
    /// Styles (spec §9.4).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Editor.
    pub fn add_style(&mut self, style: &Style) -> Result<StyleId> {
        let _ = style;
        self.poisoned.check()?;
        Ok(StyleId::DEFAULT)
    }

    /// Accepts `range` and `style` and discards them: a csv has no Styles,
    /// and no Cell is made.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Editor.
    pub fn set_style(&mut self, range: CellRange, style: &Style) -> Result<()> {
        let _ = (range, style);
        self.poisoned.check()
    }

    /// Accepts `range` and discards it: a csv has no Styles.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Editor.
    pub fn clear_style(&mut self, range: CellRange) -> Result<()> {
        let _ = range;
        self.poisoned.check()
    }

    /// Writes the csv to `sink`, which it returns. The Editor is closed even
    /// if saving fails, and `sink` can then hold a part of the file.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a password, before anything is written;
    /// - [`ErrorKind::InvalidValue`] as in [`set_cell`](Self::set_cell);
    /// - [`ErrorKind::Corrupt`] for an invalid byte or an enclosure never
    ///   closed, when there is something to change;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if a record does not fit;
    /// - [`ErrorKind::Io`] if reading the source or writing `sink` fails.
    pub fn save<W: Write>(mut self, sink: W, options: SaveOptions) -> Result<W> {
        self.poisoned.check()?;
        options.password_after(None, Format::Csv)?;
        let mut out = BufWriter::new(sink);
        if self.changes.is_empty() && self.added.is_none() {
            self.rewind(0)?;
            let mut source = BufReader::new(&mut self.source);
            io::copy(&mut source, &mut out).map_err(cannot_write)?;
        } else {
            self.save_changes(&mut out)?;
        }
        out.into_inner()
            .map_err(|error| cannot_write(error.into_error()))
    }

    /// Goes to `after` bytes past the start of the csv.
    fn rewind(&mut self, after: usize) -> Result<()> {
        let to = SeekFrom::Start(self.origin + after as u64);
        self.source.seek(to).map(drop).map_err(cannot_read)
    }

    fn save_changes(&mut self, out: &mut impl Write) -> Result<()> {
        self.rewind(0)?;
        let first = Tokenizer::new(BufReader::new(&mut self.source), &self.options)?;
        let (sep, ending) = first.first_line(&mut self.budget)?;
        let mut options = self.options.clone();
        options.delimiter = sep.or(options.delimiter);
        // The first row of the added ones, after what the file and the other
        // changes leave.
        let first_added = match &self.added {
            Some(_) => Some(self.after_last_row(&options, sep.is_some())?),
            None => None,
        };
        let ending = ending.unwrap_or(options.line_ending);
        let (mut added, count) = self.spooled()?;
        let mut output = Output::new(out, &options, ending, self.encoding)?;
        output.no_bom = self.bom_len == 0;

        // The BOM of the file, as it is.
        self.rewind(0)?;
        let mut bom = [0; 4];
        let bom = &mut bom[..self.bom_len];
        self.source.read_exact(bom).map_err(cannot_read)?;
        output.write(bom)?;

        let source = BufReader::new(&mut self.source);
        let mut tokenizer = Tokenizer::tracking(source, &options, self.encoding);
        // The output is at the start of a line.
        let mut ended = true;
        if sep.is_some() {
            ended = tokenizer.skip_line()?;
            output.write(tokenizer.kept())?;
            tokenizer.forget();
        }
        let mut kept = Charge::default();
        let mut row = 0_u64;
        loop {
            let Some(record) = tokenizer.next_record(&mut self.budget)? else {
                break;
            };
            // The bytes of the record are held while it is written again.
            let held = record.bytes.len().saturating_sub(kept.bytes());
            kept.add(&mut self.budget, held)?;
            let edits = edits_of(&mut self.changes, &mut added, first_added, row)?;
            // Sets only the fields that are there or not empty.
            let fields = record.stops.len();
            // Only a last record with no line end can leave a shift open.
            let last_kept = fields
                .checked_sub(1)
                .and_then(|at| u16::try_from(at).ok())
                .is_none_or(|at| !edits.contains_key(&at));
            output.shifted = record.line_end.is_none()
                && self.encoding.name() == "ISO-2022-JP"
                && last_kept
                && shifted(record.bytes);
            if edits
                .iter()
                .all(|(&column, text)| usize::from(column) >= fields && text.is_empty())
            {
                output.write(record.bytes)?;
            } else {
                let sep_like = row == 0 && self.options.delimiter.is_none() && sep.is_none();
                rewrite(
                    &mut output,
                    &record,
                    &edits,
                    row,
                    sep_like,
                    &mut self.budget,
                )?;
            }
            ended = record.line_end.is_some();
            row += 1;
            let capacity = tokenizer.kept_capacity();
            tokenizer.forget();
            kept.clear(&mut self.budget);
            kept.add(&mut self.budget, capacity)?;
        }
        // The LF of the CR LF of the last record, or an escape sequence.
        output.write(tokenizer.kept())?;
        drop(tokenizer);

        // The rows that are not in the file.
        let last_added = first_added.map(|first| first + count - 1);
        let last = last_set(&self.changes).max(last_added);
        let Some(last) = last.filter(|&last| last >= row) else {
            return Ok(());
        };
        if !ended {
            let end = output.ending.clone();
            output.unshift();
            output.end_record(&end)?;
        }
        let rows = (row..=last, added, first_added);
        self.write_new_rows(&mut output, rows)
    }

    /// Writes the rows of `rows`, which the file does not have.
    fn write_new_rows<W: Write>(
        &mut self,
        output: &mut Output<W>,
        (rows, mut added, first_added): (RangeInclusive<u64>, Option<Spooled>, Option<u64>),
    ) -> Result<()> {
        for row in rows {
            let edits = edits_of(&mut self.changes, &mut added, first_added, row)?;
            let columns = edits
                .iter()
                .rev()
                .find(|(_, text)| !text.is_empty())
                .map_or(0, |(&column, _)| usize::from(column) + 1);
            for column in 0..columns {
                if column > 0 {
                    let mut bytes = [0; 4];
                    let delimiter = output.delimiter.encode_utf8(&mut bytes);
                    output.push_raw(delimiter, &mut self.budget)?;
                }
                let text = u16::try_from(column).ok().and_then(|c| edits.get(&c));
                let text = text.map_or("", String::as_str);
                output.push_field(text, row == 0 && column == 0, &mut self.budget)?;
            }
            check_start(output, row)?;
            let end = output.ending.clone();
            output.end_record(&end)?;
        }
        Ok(())
    }

    /// The row after the last one with a field that is not empty, once the
    /// changes are made.
    fn after_last_row(&mut self, options: &CsvOptions, sep: bool) -> Result<u64> {
        let mut last = last_set(&self.changes);
        self.rewind(self.bom_len)?;
        let source = BufReader::new(&mut self.source);
        let mut tokenizer = Tokenizer::tracking(source, options, self.encoding);
        if sep {
            tokenizer.skip_line()?;
        }
        let mut row = 0_u64;
        while let Some(record) = tokenizer.next_record(&mut self.budget)? {
            let of_row = u32::try_from(row).ok();
            let is_set = |column| {
                let at = of_row.zip(u16::try_from(column).ok());
                at.is_some_and(|at| self.changes.contains_key(&at))
            };
            let left = record
                .fields()
                .enumerate()
                .any(|(column, field)| !field.is_empty() && !is_set(column));
            if left {
                last = last.max(Some(row));
            }
            row += 1;
            tokenizer.forget();
        }
        Ok(last.map_or(0, |last| last + 1))
    }

    /// The added rows, to read back, and how many they are.
    fn spooled(&mut self) -> Result<(Option<Spooled>, u64)> {
        let Some(rows) = self.added.take() else {
            return Ok((None, 0));
        };
        let failed = io_error("cannot read a temporary file");
        let file = rows.file.into_inner();
        let mut file = file.map_err(|error| failed(error.into_error()))?;
        file.rewind().map_err(&failed)?;
        let spooled = Spooled {
            tokenizer: Tokenizer::new(BufReader::new(file), &spool_options())?,
            budget: MemoryBudget::new(self.budget.limit())?,
        };
        Ok((Some(spooled), rows.count))
    }

    /// Remembers that the file was opened from `path`.
    pub(crate) fn opened_from(&mut self, path: &Path) -> Result<()> {
        self.opened = Some(OpenedPath::of(path)?);
        Ok(())
    }

    /// Writes the csv to the file at `path`, replacing the one that is there,
    /// also the one that is open: through a hidden file next to it, so that
    /// `path` stays as it was if anything fails (spec §10.4). The Editor is
    /// closed even if saving fails.
    ///
    /// On the path the file was opened from ([`edit_path`](crate::edit_path)),
    /// a symbolic link is followed and the file it led to at the opening is
    /// replaced. On any other path a link is itself replaced, and the
    /// extension must not be that of another File Format.
    ///
    /// # Errors
    ///
    /// Those of [`save`](Self::save), [`ErrorKind::Usage`] if `path` has no
    /// file name or such an extension, before the destination is touched, and
    /// [`ErrorKind::Io`] if the file cannot be created or replaced.
    pub fn save_path(mut self, path: impl AsRef<Path>, options: SaveOptions) -> Result<()> {
        let path = path.as_ref();
        let opened = self.opened.take().and_then(|opened| opened.file_for(path));
        let destination = if let Some(file) = opened {
            file
        } else {
            check_extension(path)?;
            path.to_path_buf()
        };
        let (file, pending) = SiblingFile::create(&destination)?.split();
        // `save` closes the source, which Windows may refuse to replace.
        let file = self.save(file, options)?;
        pending.persist(&file)
    }

    /// Saves to an encrypted temporary file, to copy from its start to `name`,
    /// a URL of the Binding, as [`xlsx::Editor`](crate::xlsx::Editor) does
    /// (spec §9.6).
    pub(crate) fn save_temporary(self, name: &Path, options: SaveOptions) -> Result<TempFile> {
        check_extension(name)?;
        let file = self.temp.file()?;
        let mut file = self.save(file, options)?;
        file.rewind()
            .map_err(io_error("cannot read a temporary file"))?;
        Ok(file)
    }

    /// The name of the one Sheet, or the error of a poisoned Editor.
    pub(crate) fn current_name(&self) -> Result<&str> {
        self.poisoned.check()?;
        Ok(self.sheets[0].name())
    }
}

/// The added rows, read back one at a time.
struct Spooled {
    tokenizer: Tokenizer<BufReader<TempFile>>,
    /// Their records were counted as they were written.
    budget: MemoryBudget,
}

/// The fields to set in `row`: those of the changes, which go, and over them
/// those of the added row that lands there, from `first` on.
fn edits_of(
    changes: &mut Changes,
    added: &mut Option<Spooled>,
    first: Option<u64>,
    row: u64,
) -> Result<Fields> {
    let mut fields = Fields::new();
    // The rows come in order, so those of `row` are the first ones left.
    while let Some(change) = changes.first_entry()
        && u64::from(change.key().0) == row
    {
        let ((_, column), text) = change.remove_entry();
        fields.insert(column, text);
    }
    if let (Some(added), Some(first)) = (added, first)
        && row >= first
        && let Some(record) = added.tokenizer.next_record(&mut added.budget)?
    {
        for (column, field) in record.fields().enumerate() {
            if let Ok(column) = u16::try_from(column)
                && !field.is_empty()
            {
                fields.insert(column, field.to_owned());
            }
        }
    }
    Ok(fields)
}

/// The last row with a change that is not empty.
fn last_set(changes: &Changes) -> Option<u64> {
    let set = changes.iter().rev().find(|(_, text)| !text.is_empty());
    set.map(|(&(row, _), _)| row.into())
}

/// Whether the last escape of `bytes`, in ISO-2022-JP, leaves ASCII.
// shortcut: a JIS Roman set left open across lines is not seen: a new `\` or
// `~` would read as `¥` or `‾`. Track it over the whole file if one turns up.
fn shifted(bytes: &[u8]) -> bool {
    let escape = bytes.iter().rposition(|&byte| byte == 0x1B);
    escape.is_some_and(|at| !bytes[at..].starts_with(b"\x1B(B"))
}

/// An encoder of pieces that do not start the file.
fn past_start(encoding: Encoding) -> Result<Encoder> {
    let mut encoder = Encoder::new(encoding, false);
    encoder.encode("    ", &mut Vec::new())?;
    Ok(encoder)
}

/// Spec §9.4: the first bytes of a file without a BOM must not read as one.
fn check_start<W>(output: &Output<W>, row: u64) -> Result<()> {
    if row != 0 || !output.no_bom || bom_of(&output.record).is_none() {
        return Ok(());
    }
    let at = Location::default().with_sheet("Sheet1");
    Err(Error::new(
        ErrorKind::InvalidValue,
        "the csv would start with a BOM, so it would not read back the same",
    )
    .with_location(at.with_row(0).with_column(0)))
}

/// Writes `record`, the one of row `row`, with the fields of `edits`; the
/// other fields, the delimiters and the line end keep their bytes.
fn rewrite<W: Write>(
    output: &mut Output<W>,
    record: &Record<'_>,
    edits: &Fields,
    row: u64,
    sep_like: bool,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let bytes = record.bytes;
    let fields = record.stops.len();
    let columns = edits
        .iter()
        .rev()
        .find(|(_, text)| !text.is_empty())
        .map_or(0, |(&column, _)| usize::from(column) + 1)
        .max(fields);
    // The LF of the CR LF before.
    output.write(&bytes[..record.start])?;
    // A first line that was not a `sep=` one must not become one: `sep=,`
    // with its second field emptied.
    let becomes_sep = sep_like
        && columns == 2
        && !edits.contains_key(&0)
        && edits.get(&1).is_some_and(String::is_empty)
        && record
            .fields()
            .next()
            .is_some_and(|field| field.trim_start_matches(' ').eq_ignore_ascii_case("sep="))
        && bytes[record.start..].first() != Some(&b'"');
    // The end of the field before `column`, past its delimiter.
    let mut start = record.start;
    for column in 0..columns {
        // Where the field ends, before its delimiter or line end.
        let stop = record.stops.get(column).copied();
        let terminated = column + 1 < fields || record.line_end.is_some();
        let end = stop.map(|stop| if terminated { stop - output.unit } else { stop });
        if column > 0 {
            match column.checked_sub(1).and_then(|c| record.stops.get(c)) {
                Some(&stop) if column < fields => {
                    output.copy(&bytes[stop - output.unit..stop], budget)?;
                }
                _ => {
                    let mut buffer = [0; 4];
                    let delimiter = output.delimiter.encode_utf8(&mut buffer);
                    output.unshift();
                    output.push_raw(delimiter, budget)?;
                }
            }
        }
        let new = u16::try_from(column).ok().and_then(|c| edits.get(&c));
        if let Some(text) = new {
            if becomes_sep && column == 1 {
                output.record.extend_from_slice(&output.empty);
            } else {
                output.push_field(text, row == 0 && column == 0, budget)?;
            }
        } else if let Some(end) = end {
            output.copy(&bytes[start..end], budget)?;
        }
        start = stop.unwrap_or(start);
    }
    if edits.contains_key(&0) {
        check_start(output, row)?;
    }
    let line_end = match record.line_end {
        Some(_) => &bytes[record.stops[fields - 1] - output.unit..],
        None => &[],
    };
    output.end_record(line_end)
}

/// Checks that the extension of `path` is not that of another File Format
/// (spec §9.6).
fn check_extension(path: &Path) -> Result<()> {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !matches!(
        extension.to_ascii_lowercase().as_str(),
        "xlsx" | "xlsm" | "xltx" | "xltm" | "ods" | "ots" | "xls" | "xlt"
    ) {
        return Ok(());
    }
    Err(Error::new(
        ErrorKind::Usage,
        format!(
            "the extension of '{}' says another file than the csv being saved",
            path.display()
        ),
    ))
}
