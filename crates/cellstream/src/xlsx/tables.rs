//! The tables of Excel of a Sheet ([ECMA-376-1] §18.5): the Editor keeps
//! their header and totals rows, and grows them over the rows added right
//! below (spec §9.6).

use std::io::{BufRead, BufReader, Read, Seek, Write};

use super::package::{MAIN_NS, TABLE_REL};
use super::rewrite::{Change, NEW_ARRAY, Written, first_cell, location};
use super::unread::each_relationship;
use super::xstring::decode_xstring;
use super::{broken, corrupt};
use crate::memory::{Charge, MemoryBudget};
use crate::merges::intersects;
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;
use crate::zip_source::ZipSource;
use crate::{CellRange, Error, ErrorKind, Result};

use super::edit_strings::Text;

/// A table of a Sheet and what the added rows make of it.
pub(crate) struct Table {
    /// The index of its Sheet.
    pub(super) sheet: usize,
    pub(super) part: String,
    pub(super) name: String,
    pub(super) id: u32,
    pub(super) area: CellRange,
    pub(super) header_rows: u32,
    pub(super) totals_rows: u32,
    /// From the first column of `area`.
    pub(super) columns: Vec<Column>,
    /// A query fills it, whose own part lists the columns too.
    pub(super) queried: bool,
    /// An XML fills it, or some of its columns.
    pub(super) mapped: bool,
    /// With added rows that may grow it, the first row that it cannot take.
    pub(super) growth: Option<u32>,
    /// Its last row, after the growth.
    bottom: u32,
}

/// A column: what its header and totals rows hold.
#[derive(Default)]
pub(super) struct Column {
    pub(super) id: u32,
    pub(super) name: String,
    /// An XML fills it.
    pub(super) mapped: bool,
    /// The text of the totals row.
    label: Option<String>,
    total: Total,
}

/// How the totals row of a column is computed.
#[derive(Default)]
enum Total {
    #[default]
    None,
    /// By a function of `totalsRowFunction`.
    Function,
    /// By the `totalsRowFormula`, with this text.
    Custom(String),
}

impl Table {
    /// Refuses a change to the Cell at `row` and `column` of `sheet` that the
    /// header or the totals row of one of the `tables` of the Sheet `index`
    /// cannot take: Excel opens no file with them. A new array Formula is
    /// refused over any Cell of a table, also grown.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`].
    pub(super) fn check(
        tables: &[Self],
        (index, sheet): (usize, &str),
        (row, column): (u32, u32),
        change: &Change,
    ) -> Result<()> {
        if let Some((_, range)) = change.array {
            Self::check_over(tables, (index, sheet), range, NEW_ARRAY)?;
        }
        let holds = |table: &&Self| table.sheet == index && table.holds(row, column);
        let Some(table) = tables.iter().find(holds) else {
            return Ok(());
        };
        let area = table.area;
        let at = column - u32::from(area.first_column());
        let Some(column_of) = usize::try_from(at)
            .ok()
            .and_then(|at| table.columns.get(at))
        else {
            return Ok(());
        };
        let formula = change.formula.as_deref();
        // The text that the Cell takes, if it is not another kind of Value.
        let text = match &change.value {
            Written::Empty => Some(""),
            Written::Text(Text::Plain(text)) => Some(text.as_str()),
            Written::Text(Text::Rich(rich)) => Some(rich.text()),
            _ => None,
        };
        let emptied = matches!(change.value, Written::Empty);
        let why = if row - area.first_row() < table.header_rows {
            let kept = formula.is_none() && text == Some(&column_of.name);
            (!kept).then(|| format!("is in the header, whose name is {:?}", column_of.name))
        } else if area.last_row() - row >= table.totals_rows {
            None
        } else if !matches!(column_of.total, Total::None) {
            let custom = match &column_of.total {
                Total::Custom(custom) => Some(custom.as_str()),
                _ => None,
            };
            let kept = formula.is_none_or(|formula| custom == Some(formula));
            (!kept).then(|| "computes a total, which takes a Value only".to_owned())
        } else {
            let label = column_of.label.as_deref();
            let kept = formula.is_none()
                && (emptied || text.is_some_and(|text| label.is_none_or(|label| text == label)));
            (!kept).then(|| match label {
                Some(label) => format!("is in the totals row, whose text is {label:?}"),
                None => "is in the totals row, which takes a text only there".to_owned(),
            })
        };
        let Some(why) = why else {
            return Ok(());
        };
        let why = format!("the Cell of the table {} {why}", table.name);
        Err(Error::new(ErrorKind::EditRefused, why).with_location(location(sheet, row, column)))
    }

    /// Refuses `what`, a new array Formula or merge of `sheet`, whose `range`
    /// shares a Cell with one of the `tables` of the Sheet `index`, also
    /// grown.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`], at the first Cell of `range`.
    pub(crate) fn check_over(
        tables: &[Self],
        (index, sheet): (usize, &str),
        range: CellRange,
        what: &str,
    ) -> Result<()> {
        let Some(table) = tables.iter().find(|table| {
            table.sheet == index
                && intersects(range, table.longer(table.area).unwrap_or(table.area))
        }) else {
            return Ok(());
        };
        let why = format!(
            "{what} in {range} shares a Cell with the table {}, which cannot hold one",
            table.name
        );
        Err(Error::new(ErrorKind::EditRefused, why).with_location(first_cell(range, sheet)))
    }

    fn holds(&self, row: u32, column: u32) -> bool {
        let area = self.area;
        (area.first_row()..=area.last_row()).contains(&row) && self.spans(column)
    }

    fn spans(&self, column: u32) -> bool {
        let area = self.area;
        (u32::from(area.first_column())..=u32::from(area.last_column())).contains(&column)
    }

    /// Says which `tables` of the Sheet `index` the rows added from `first`
    /// may grow: those without totals row that end right above, or lower. None
    /// takes the rows of one of the `others`, or of another table.
    pub(crate) fn start_growth(
        tables: &mut [Self],
        index: usize,
        first: u32,
        others: &[CellRange],
    ) {
        let areas: Vec<_> = tables
            .iter()
            .filter(|table| table.sheet == index)
            .map(|table| table.area)
            .collect();
        for table in tables.iter_mut().filter(|table| table.sheet == index) {
            let area = table.area;
            if table.totals_rows > 0 || first > area.last_row().saturating_add(1) {
                continue;
            }
            let below = |other: &&CellRange| {
                other.last_row() > area.last_row()
                    && other.first_column() <= area.last_column()
                    && other.last_column() >= area.first_column()
            };
            let limit = others.iter().chain(&areas).filter(below);
            let limit = limit
                .map(|other| other.first_row().max(area.last_row() + 1))
                .min();
            table.growth = Some(limit.unwrap_or(u32::MAX));
        }
    }

    /// Grows the `tables` of the Sheet `index` over an added Cell at `row` and
    /// `column` of `sheet`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] if one would take a merge, a pivot table or
    /// another table.
    pub(crate) fn grow(
        tables: &mut [Self],
        (index, sheet): (usize, &str),
        (row, column): (u32, u32),
    ) -> Result<()> {
        for table in tables.iter_mut().filter(|table| table.sheet == index) {
            let Some(limit) = table.growth else {
                continue;
            };
            if row <= table.bottom || !table.spans(column) {
                continue;
            }
            if row >= limit {
                let why = format!(
                    "the table {} cannot grow down to the Cell, over the merge, pivot table \
                     or table that starts in row {}",
                    table.name,
                    u64::from(limit) + 1
                );
                return Err(Error::new(ErrorKind::EditRefused, why)
                    .with_location(location(sheet, row, column)));
            }
            table.bottom = row;
        }
        Ok(())
    }

    /// A database range of an ods over `area`, which grows as a table of
    /// Excel does, unless it has a totals row (spec §9.6).
    pub(crate) fn database_range(
        sheet: usize,
        name: String,
        area: CellRange,
        totals: bool,
    ) -> Self {
        Self {
            sheet,
            part: String::new(),
            name,
            id: 0,
            area,
            header_rows: 0,
            totals_rows: u32::from(totals),
            columns: Vec::new(),
            queried: false,
            mapped: false,
            growth: None,
            bottom: area.last_row(),
        }
    }

    /// The area that the added rows have grown it to, `None` if they did not.
    pub(crate) fn grown_area(&self) -> Option<CellRange> {
        self.longer(self.area).filter(|_| self.grown())
    }

    /// Whether the added rows have grown it.
    pub(super) fn grown(&self) -> bool {
        self.bottom > self.area.last_row()
    }

    /// Writes to the entry `name` of `zip` its part, read by `xml`, down to
    /// its new last row, its filter too.
    pub(super) fn write<B: BufRead, W: Write>(
        &self,
        mut xml: XmlReader<B, true>,
        zip: &mut ZipArchive<W>,
        name: &str,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        zip.start_entry(name)?;
        let mut depth = 0_usize;
        loop {
            let mut tag = None;
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    let filter = depth == 2 && element.is(MAIN_NS, "autoFilter");
                    if depth == 1 || filter {
                        let range = element.attribute(None, "ref")?;
                        let range = range.and_then(|range| range.trim().parse::<CellRange>().ok());
                        // `insertRow` says that the one row is still empty.
                        let dropped: &[&str] = if depth == 1 { &["insertRow"] } else { &[] };
                        let longer = range.and_then(|range| self.longer(range));
                        if let Some(longer) = longer {
                            let longer = longer.to_string();
                            let mut new = element.start_tag(dropped, &[("ref", &longer)])?;
                            if element.is_self_closing() {
                                new.insert(new.len() - 1, '/');
                            }
                            tag = Some(new);
                        }
                    }
                }
                XmlEvent::End => depth = depth.saturating_sub(1),
                XmlEvent::Eof => break,
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
            zip.write(tag.as_deref().map_or(xml.raw(), str::as_bytes))?;
        }
        zip.write(xml.raw())?;
        xml.release(budget);
        Ok(())
    }

    /// `range` down to the new last row.
    fn longer(&self, range: CellRange) -> Option<CellRange> {
        let (first, left, right) = (range.first_row(), range.first_column(), range.last_column());
        CellRange::new(first, left, self.bottom, right)
    }
}

/// Adds to `tables` those of the Sheet `sheet`, whose part is `name`, counted
/// in `charge`.
///
/// # Errors
///
/// `Corrupt` for one that cannot be found or read, as a change could be in
/// it, `MemoryBudgetExceeded` if they do not fit, `Io` if reading fails.
pub(super) fn read<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    name: &str,
    sheet: usize,
    tables: &mut Vec<Table>,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let mut parts: Vec<String> = Vec::new();
    each_relationship(zip, name, budget, |kind, target, budget| {
        if kind == TABLE_REL {
            let target = target.ok_or_else(|| corrupt(name, "a table is outside the package"))?;
            charge.add(budget, target.len())?;
            charge.push(&mut parts, target.to_owned(), budget)?;
        }
        Ok(())
    })?;
    for part in parts {
        let entry = zip.entry(&part)?;
        let entry = entry.ok_or_else(|| corrupt(&part, "the part is missing"))?;
        let xml = XmlReader::new(BufReader::new(entry), &part);
        let table = read_table(xml, &part, sheet, charge, budget)?;
        charge.push(tables, table, budget)?;
    }
    Ok(())
}

fn read_table<B: BufRead>(
    mut xml: XmlReader<B>,
    part: &str,
    sheet: usize,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Table> {
    let (mut name, mut area, mut header_rows, mut totals_rows) = (String::new(), None, 1, 0);
    let mut columns: Vec<Column> = Vec::new();
    let (mut table_id, mut queried, mut mapped) = (0, false, false);
    let mut depth = 0_usize;
    let (mut in_columns, mut in_formula) = (false, false);
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                let text = |name| -> Result<Option<String>> {
                    let value = element.attribute(None, name)?;
                    Ok(value.map(|value| decode_xstring(&value).into_owned()))
                };
                let number = |name, default| -> Result<u32> {
                    let value = element.attribute(None, name)?;
                    let value = value.and_then(|value| value.trim().parse().ok());
                    Ok(value.unwrap_or(default))
                };
                match depth {
                    1 => {
                        name = text("displayName")?.unwrap_or_default();
                        let range = element.attribute(None, "ref")?;
                        area = range.and_then(|range| range.trim().parse::<CellRange>().ok());
                        table_id = number("id", 0)?;
                        let kind = element.attribute(None, "tableType")?;
                        queried = kind.as_deref() == Some("queryTable");
                        mapped = kind.as_deref() == Some("xml");
                        header_rows = number("headerRowCount", 1)?;
                        totals_rows = number("totalsRowCount", 0)?;
                    }
                    2 => in_columns = element.is(MAIN_NS, "tableColumns"),
                    3 if in_columns && element.is(MAIN_NS, "tableColumn") => {
                        let function = element.attribute(None, "totalsRowFunction")?;
                        let column = Column {
                            id: number("id", 0)?,
                            name: text("name")?.unwrap_or_default(),
                            mapped: false,
                            label: text("totalsRowLabel")?,
                            total: match function.as_deref() {
                                None | Some("none") => Total::None,
                                Some("custom") => Total::Custom(String::new()),
                                Some(_) => Total::Function,
                            },
                        };
                        let label = column.label.as_deref().map_or(0, str::len);
                        charge.add(budget, column.name.len() + label)?;
                        charge.push(&mut columns, column, budget)?;
                    }
                    4 if in_columns => {
                        in_formula = element.is(MAIN_NS, "totalsRowFormula");
                        if let Some(column) = columns.last_mut() {
                            column.mapped |= element.is(MAIN_NS, "xmlColumnPr");
                        }
                    }
                    _ => {}
                }
            }
            XmlEvent::Text(piece) if in_formula => {
                charge.add(budget, piece.len())?;
                if let Some(Column {
                    total: Total::Custom(custom),
                    ..
                }) = columns.last_mut()
                {
                    custom.push_str(&piece);
                }
            }
            XmlEvent::End => {
                in_formula = false;
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => break,
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
    }
    xml.release(budget);
    let area = area.ok_or_else(|| broken("the table has no range that can be read"))?;
    charge.add(budget, name.len() + part.len())?;
    Ok(Table {
        sheet,
        part: part.to_owned(),
        name,
        id: table_id,
        area,
        header_rows,
        totals_rows,
        columns,
        queried,
        mapped,
        growth: None,
        bottom: area.last_row(),
    })
}
