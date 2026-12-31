//! The rows that the Editor adds at the end of a Sheet of an xls (spec §9.6):
//! they wait in a temporary file, as the row they start at depends on the whole
//! Sheet and on the other changes. In `save` each row gets its cell formats and
//! its Shared Strings and waits in another one for the Sheet to be written.

use std::collections::BTreeMap;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};

use super::edit_cells::Written;
use super::record::Record;
use super::sheet::MAX_ROW;
use crate::process::Owned;
use crate::temp::TempFile;
use crate::xlsx::append::{
    read, read_option, read_rich, read_u32, write_len, write_option, write_rich,
};
use crate::xlsx::edit_strings::Text;
use crate::{Error, ErrorKind, Result, StyleId};

/// A Cell of an added row, as `append_row` takes it.
pub(super) struct Appended {
    pub(super) column: u16,
    /// Over the Style that the Cell has.
    pub(super) style: Option<StyleId>,
    /// The text of the Formula, whose Cached Result is `value`, and how many
    /// [`Renames`](crate::sheet_name::Renames) came before it.
    pub(super) formula: Option<String>,
    pub(super) known: usize,
    /// The Formula is an array of the Cell alone.
    pub(super) array: bool,
    /// Never a `Formula`: that is compiled in `save`.
    pub(super) value: Written,
}

/// What an added Cell is once `save` has its cell format.
pub(super) enum Content {
    /// Not a text: each has its index in the Shared Strings Table.
    Value(Written),
    /// Those of a Formula.
    Records(Vec<Record>),
}

/// The Cells of an added row by column, each with its XF.
pub(super) type Row = BTreeMap<u16, (u16, Content)>;

/// The rows added to a Sheet, before the save.
pub(super) struct NewRows {
    file: BufWriter<Owned<TempFile>>,
    /// The rows, also those without Cells.
    pub(super) count: u32,
    /// One has a text for the Shared Strings Table.
    pub(super) texts: bool,
}

impl NewRows {
    pub(super) fn new(file: TempFile) -> Self {
        Self {
            file: BufWriter::new(Owned::new(file)),
            count: 0,
            texts: false,
        }
    }

    /// Adds a row of `cells`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for more rows than the grid has, and
    /// [`ErrorKind::Io`] if the temporary file fails: the rows are then lost.
    pub(super) fn add(&mut self, cells: &[Appended]) -> Result<()> {
        if self.count > MAX_ROW {
            return Err(no_room());
        }
        write_row(&mut self.file, cells).map_err(write_failed)?;
        self.texts |= cells
            .iter()
            .any(|cell| cell.formula.is_none() && matches!(cell.value, Written::Text(_)));
        self.count += 1;
        Ok(())
    }

    /// The rows from the first, to read with [`read_row`].
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if the temporary file fails.
    pub(super) fn rows(self) -> Result<BufReader<TempFile>> {
        let file = self.file.into_inner();
        let mut file = file
            .map_err(|error| write_failed(error.into_error()))?
            .into_inner();
        file.rewind().map_err(read_failed)?;
        Ok(BufReader::new(file))
    }
}

/// The added rows of a Sheet with their cell formats, by the row each goes to.
pub(super) struct Placed {
    file: BufWriter<Owned<TempFile>>,
    /// The position of the next row.
    end: u64,
}

impl Placed {
    pub(super) fn new(file: TempFile) -> Self {
        Self {
            file: BufWriter::new(Owned::new(file)),
            end: 0,
        }
    }

    /// Keeps `row`, and returns where it is for [`PlacedRows::row`].
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if the temporary file fails.
    pub(super) fn add(&mut self, row: &Row) -> Result<u64> {
        let at = self.end;
        let mut bytes = Vec::new();
        write_placed(&mut bytes, row).map_err(write_failed)?;
        self.file.write_all(&bytes).map_err(write_failed)?;
        self.end += bytes.len() as u64;
        Ok(at)
    }

    /// The rows to read back.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if the temporary file fails.
    pub(super) fn finish(self) -> Result<PlacedRows> {
        let file = self.file.into_inner();
        let file = file.map_err(|error| write_failed(error.into_error()))?;
        Ok(PlacedRows(file.into_inner()))
    }
}

/// The rows of [`Placed`].
pub(super) struct PlacedRows(TempFile);

impl PlacedRows {
    /// The row that was kept at `at`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if the temporary file fails.
    pub(super) fn row(&mut self, at: u64) -> Result<Row> {
        self.0.seek(SeekFrom::Start(at)).map_err(read_failed)?;
        read_placed(&mut BufReader::new(&mut self.0)).map_err(read_failed)
    }
}

pub(super) fn read_failed(source: io::Error) -> Error {
    Error::io(
        "cannot read the added rows from their temporary file",
        source,
    )
}

fn write_failed(source: io::Error) -> Error {
    Error::io("cannot write the added rows to a temporary file", source)
}

/// The error of the rows that do not fit in the grid.
pub(super) fn no_room() -> Error {
    let why = "the added rows go beyond the 65,536 rows of xls";
    Error::new(ErrorKind::LimitExceeded, why)
}

fn write_row(out: &mut impl Write, cells: &[Appended]) -> io::Result<()> {
    write_len(out, cells.len())?;
    for cell in cells {
        out.write_all(&cell.column.to_le_bytes())?;
        let style = cell.style.and_then(StyleId::index).map(|style| style + 1);
        write_len(out, style.unwrap_or(0))?;
        write_option(out, cell.formula.as_deref())?;
        write_len(out, cell.known)?;
        out.write_all(&[u8::from(cell.array)])?;
        write_value(out, &cell.value)?;
    }
    Ok(())
}

/// The next row that [`write_row`] wrote.
pub(super) fn read_row(from: &mut impl Read) -> io::Result<Vec<Appended>> {
    let mut cells = Vec::new();
    for _ in 0..read_u32(from)? {
        cells.push(Appended {
            column: u16::from_le_bytes(read(from)?),
            style: read_u32(from)?.checked_sub(1).map(StyleId::from_index),
            formula: read_option(from)?,
            known: usize::try_from(read_u32(from)?).map_err(io::Error::other)?,
            array: read(from)? == [1],
            value: read_value(from)?,
        });
    }
    Ok(cells)
}

fn write_placed(out: &mut impl Write, row: &Row) -> io::Result<()> {
    write_len(out, row.len())?;
    for (column, (xf, content)) in row {
        out.write_all(&column.to_le_bytes())?;
        out.write_all(&xf.to_le_bytes())?;
        match content {
            Content::Value(value) => {
                out.write_all(&[0])?;
                write_value(out, value)?;
            }
            Content::Records(records) => {
                out.write_all(&[1])?;
                write_len(out, records.len())?;
                for record in records {
                    out.write_all(&record.kind.to_le_bytes())?;
                    write_len(out, record.data.len())?;
                    out.write_all(&record.data)?;
                }
            }
        }
    }
    Ok(())
}

fn read_placed(from: &mut impl Read) -> io::Result<Row> {
    let mut row = Row::new();
    for _ in 0..read_u32(from)? {
        let column = u16::from_le_bytes(read(from)?);
        let xf = u16::from_le_bytes(read(from)?);
        let content = if read(from)? == [0] {
            Content::Value(read_value(from)?)
        } else {
            let mut records = Vec::new();
            for _ in 0..read_u32(from)? {
                let mut record = Record::new(u16::from_le_bytes(read(from)?));
                record.data = vec![0; usize::try_from(read_u32(from)?).map_err(io::Error::other)?];
                from.read_exact(&mut record.data)?;
                records.push(record);
            }
            Content::Records(records)
        };
        row.insert(column, (xf, content));
    }
    Ok(row)
}

/// Writes a Value that is not a Formula for [`read_value`].
fn write_value(out: &mut impl Write, value: &Written) -> io::Result<()> {
    match value {
        Written::Empty => out.write_all(&[0]),
        Written::Number(number) => {
            out.write_all(&[1])?;
            out.write_all(&number.to_le_bytes())
        }
        Written::Date(serial, format) => {
            out.write_all(&[2])?;
            out.write_all(&serial.to_le_bytes())?;
            out.write_all(&format.to_le_bytes())
        }
        Written::Bool(value) => out.write_all(&[3, u8::from(*value)]),
        Written::Error(code) => out.write_all(&[4, *code]),
        Written::Label(index) => {
            out.write_all(&[5])?;
            out.write_all(&index.to_le_bytes())
        }
        Written::Text(Text::Plain(text)) => {
            out.write_all(&[6])?;
            write_option(out, Some(text))
        }
        Written::Text(Text::Rich(rich)) => {
            out.write_all(&[7])?;
            write_rich(out, rich)
        }
        Written::Formula(_) | Written::InArray(..) => {
            unreachable!("an added Formula waits as its text")
        }
    }
}

fn read_value(from: &mut impl Read) -> io::Result<Written> {
    let [kind] = read(from)?;
    Ok(match kind {
        0 => Written::Empty,
        1 => Written::Number(f64::from_le_bytes(read(from)?)),
        2 => Written::Date(
            f64::from_le_bytes(read(from)?),
            u16::from_le_bytes(read(from)?),
        ),
        3 => Written::Bool(read(from)? == [1]),
        4 => Written::Error(u8::from_le_bytes(read(from)?)),
        5 => Written::Label(read_u32(from)?),
        6 => Written::Text(Text::Plain(read_option(from)?.unwrap_or_default())),
        _ => Written::Text(Text::Rich(read_rich(from)?)),
    })
}
