//! The column widths that an Editor changes in the tables of an ods (spec
//! §5.4, §9.6): the `table:table-column` of a changed one is divided around
//! it (ODF 1.4 Part 3 §9.1.6).

use std::collections::BTreeMap;
use std::rc::Rc;

use super::TABLE_NS;
use super::edit_styles::NewStyles;
use super::rewrite::declarations;
use super::sheet::repeated;
use super::writer::push_repeated;
use crate::columns::DigitWidth;
use crate::grid::MAX_COLUMN;
use crate::memory::MemoryBudget;
use crate::reader::WidthRange;
use crate::xlsx::edit_widths::NewWidths;
use crate::xml_reader::Element;
use crate::{Location, Result};

const REPEATED: &str = "number-columns-repeated";

/// The columns of the grid.
const GRID_COLUMNS: u64 = MAX_COLUMN as u64 + 1;

/// What the changes make of the columns of one table, met in order.
#[derive(Debug, Clone)]
pub(super) struct ColumnEdit {
    /// The pixels of the columns given, `None` for the default width.
    given: Rc<BTreeMap<u16, Option<u16>>>,
    /// The widths that the file has, in increasing columns.
    old: Rc<[WidthRange]>,
    /// The pixels of the columns without a width: standard, of the file and
    /// after the changes.
    standard: u16,
    old_default: u16,
    default: u16,
    /// The columns of the `table:table-column` met.
    next: u64,
}

impl ColumnEdit {
    /// For the changes `given` to a table with the widths `old` and the
    /// default one `old_default`, in digits of `digit`.
    pub(super) fn new(
        given: &NewWidths,
        old: &[WidthRange],
        old_default: Option<u16>,
        digit: DigitWidth,
    ) -> Self {
        let pixels = |width: Option<f64>| width.map(|width| digit.pixels(width));
        let standard = digit.default_pixels();
        let old_default = old_default.unwrap_or(standard);
        let columns = given.columns.iter();
        Self {
            given: Rc::new(columns.map(|(&at, &width)| (at, pixels(width))).collect()),
            old: old.into(),
            standard,
            old_default,
            default: pixels(given.default).unwrap_or(old_default),
            next: 0,
        }
    }

    /// The new width of `column`, `None` to keep what it has. One without a
    /// width, or as wide as the default one, takes a new default width.
    fn target(&self, column: u16) -> Option<u16> {
        let at = self.old.partition_point(|range| range.last < column);
        let range = self.old.get(at).filter(|range| range.first <= column);
        let current = range.map(|range| range.pixels);
        if let Some(given) = self.given.get(&column) {
            let pixels = given.unwrap_or(self.default);
            let same = current == Some(pixels)
                || current.is_none() && pixels == self.old_default && pixels == self.default;
            return (!same).then_some(pixels);
        }
        let follows = self.default != self.old_default
            && current.map_or(self.default != self.standard, |current| {
                current == self.old_default
            });
        follows.then_some(self.default)
    }

    /// The runs of columns that take the same width, of the next `count`.
    fn runs(&mut self, count: u64) -> Vec<(u64, Option<u16>)> {
        let end = self.next.saturating_add(count);
        let mut runs: Vec<(u64, Option<u16>)> = Vec::new();
        let mut add = |count, target| match runs.last_mut() {
            Some((last, same)) if *same == target => *last += count,
            _ => runs.push((count, target)),
        };
        for column in self.next..end.min(GRID_COLUMNS) {
            add(1, u16::try_from(column).ok().and_then(|at| self.target(at)));
        }
        let past = end.saturating_sub(self.next.max(GRID_COLUMNS));
        if past > 0 {
            add(past, None);
        }
        self.next = end;
        runs
    }

    /// The attributes, after a space, that give `pixels` to a column of the
    /// column style `named`.
    fn attributes(
        &self,
        pixels: u16,
        named: Option<&str>,
        styles: &mut NewStyles,
        budget: &mut MemoryBudget,
    ) -> Result<String> {
        // Spec §5.4: a hidden column keeps the width it had.
        if pixels == 0 {
            let style = named.map(|name| {
                let mut xml = " table:style-name=\"".to_owned();
                crate::xml::push_attribute(&mut xml, name);
                xml + "\""
            });
            return Ok(style.unwrap_or_default() + " table:visibility=\"collapse\"");
        }
        // The standard default width is that of a column without one.
        let width = (pixels != self.standard || pixels != self.default).then_some(pixels);
        let style = styles.column(named, width, budget)?;
        Ok(style.map_or_else(String::new, |name| format!(" table:style-name=\"{name}\"")))
    }

    /// The elements that take the place of the start tag of `element`, the
    /// next `table:table-column`, `None` if it stays as it is.
    pub(super) fn element(
        &mut self,
        element: &Element<'_>,
        styles: &mut NewStyles,
        budget: &mut MemoryBudget,
    ) -> Result<Option<String>> {
        let found = element.attributes([
            (Some(TABLE_NS), REPEATED),
            (Some(TABLE_NS), "style-name"),
            (Some(TABLE_NS), "visibility"),
        ])?;
        let [repeat, style, _] = &found;
        let repeat_key = repeat.as_ref().map(|found| found.key.into_inner());
        let repeat = repeated(element.value(repeat.as_ref())?, REPEATED, Location::default)?;
        let runs = self.runs(repeat);
        if runs.iter().all(|(_, target)| target.is_none()) {
            return Ok(None);
        }
        let named = element.value(style.as_ref())?;
        let keys: Vec<&str> = found
            .iter()
            .flatten()
            .map(|found| found.key.into_inner())
            .collect();
        let own = declarations(element);
        let mut xml = String::new();
        let mut left = runs.len();
        for (count, target) in runs {
            left -= 1;
            // The others keep their width.
            let drop = match target {
                Some(_) => &keys[..],
                None => repeat_key.as_slice(),
            };
            let mut tag = element.start_tag(drop, &[])?;
            tag.pop();
            xml.push_str(&tag);
            if let Some(pixels) = target {
                xml.push_str(&self.attributes(pixels, named.as_deref(), styles, budget)?);
                xml.push_str(&own);
            }
            if count > 1 {
                push_repeated(
                    &mut xml,
                    "columns",
                    u32::try_from(count).unwrap_or(u32::MAX),
                );
            }
            // The last one takes the end of the element, if it has one.
            let open = left == 0 && !element.is_self_closing();
            xml.push_str(if open { ">" } else { "/>" });
        }
        Ok(Some(xml))
    }

    /// The elements for the columns of the grid that the table does not
    /// declare and that change, with the `declarations` of their prefix.
    pub(super) fn tail(
        &mut self,
        declarations: &str,
        styles: &mut NewStyles,
        budget: &mut MemoryBudget,
    ) -> Result<String> {
        let mut runs = self.runs(GRID_COLUMNS.saturating_sub(self.next));
        if runs.last().is_some_and(|(_, target)| target.is_none()) {
            runs.pop();
        }
        let mut xml = String::new();
        for (count, target) in runs {
            xml.extend(["<table:table-column", declarations]);
            if let Some(pixels) = target {
                xml.push_str(&self.attributes(pixels, None, styles, budget)?);
            }
            if count > 1 {
                push_repeated(
                    &mut xml,
                    "columns",
                    u32::try_from(count).unwrap_or(u32::MAX),
                );
            }
            xml.push_str("/>");
        }
        Ok(xml)
    }
}
