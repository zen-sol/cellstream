//! The column styles of an ods and their widths (ODF 1.4 Part 3 §17.16,
//! §20.254; spec §5.4, §9.3, Q11).

use std::collections::{BTreeMap, BTreeSet};

use super::STYLE_NS;
use crate::Result;
use crate::columns::MAX_PIXELS;
use crate::memory::{Charge, MemoryBudget};
use crate::xml_reader::Element;

/// Bytes accounted for one column style besides its strings.
const ENTRY_ESTIMATE: usize = 64;

/// The width of a column style.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Width {
    /// Pixels at 96 DPI, at most [`MAX_PIXELS`].
    Pixels(u16),
    /// A `style:column-width` that cannot be read, as written: Corrupt for
    /// a column that uses it (spec §9.3, user decision in 6.14).
    Unreadable(String),
}

/// The pixels at 96 DPI of an ODF length (ODF 1.4 Part 3 §18.3.19) in cm,
/// mm, in, pt, pc or px, rounded to the pixel and at most [`MAX_PIXELS`]
/// (spec §5.4, §9.3); another unit, a negative length or one that is not a
/// number cannot be read.
pub(super) fn width(text: &str) -> Width {
    let trimmed = text.trim();
    let unit = trimmed.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    let number = &trimmed[..trimmed.len() - unit.len()];
    let per_unit = match unit {
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "in" => 96.0,
        "pt" => 96.0 / 72.0,
        "pc" => 96.0 / 6.0,
        "px" => 1.0,
        _ => return Width::Unreadable(text.to_owned()),
    };
    match number.parse::<f64>() {
        Ok(value) if value.is_finite() => {
            let pixels = (value * per_unit).round().min(f64::from(MAX_PIXELS));
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "pixels is finite, not negative and capped at MAX_PIXELS"
            )]
            let pixels = pixels as u16;
            Width::Pixels(pixels)
        }
        _ => Width::Unreadable(text.to_owned()),
    }
}

/// A column style as written: its parent and its own width.
#[derive(Debug, Default)]
pub(super) struct Written {
    parent: Option<String>,
    width: Option<Width>,
}

impl Written {
    /// The column style that `element` opens, if it is a `style:style` of
    /// the family `table-column` with a name, and its name.
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::Corrupt`] for attributes that are not well
    /// formed.
    pub(super) fn open(element: &Element<'_>) -> Result<Option<(String, Self)>> {
        let family = element.attribute(Some(STYLE_NS), "family")?;
        if !element.is(STYLE_NS, "style") || family.as_deref() != Some("table-column") {
            return Ok(None);
        }
        let Some(name) = element.attribute(Some(STYLE_NS), "name")? else {
            return Ok(None);
        };
        let parent = element.attribute(Some(STYLE_NS), "parent-style-name")?;
        let written = Self {
            parent: parent.map(std::borrow::Cow::into_owned),
            width: None,
        };
        Ok(Some((name.into_owned(), written)))
    }

    /// Reads `element`, a child of the style: §17.16
    /// `style:table-column-properties` with §20.254 `style:column-width`.
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::Corrupt`] for attributes that are not well
    /// formed.
    pub(super) fn child(&mut self, element: &Element<'_>) -> Result<()> {
        if element.is(STYLE_NS, "table-column-properties")
            && let Some(text) = element.attribute(Some(STYLE_NS), "column-width")?
        {
            self.width = Some(width(&text));
        }
        Ok(())
    }

    fn bytes(&self, name: &str) -> usize {
        let unreadable = match &self.width {
            Some(Width::Unreadable(text)) => text.len(),
            _ => 0,
        };
        name.len() + self.parent.as_ref().map_or(0, String::len) + unreadable + ENTRY_ESTIMATE
    }
}

/// The column styles while the package opens: the common ones of
/// `styles.xml` and the automatic ones of `content.xml`.
#[derive(Default)]
pub(super) struct ColumnSheet {
    common: BTreeMap<String, Written>,
    automatic: BTreeMap<String, Written>,
    charge: Charge,
}

impl ColumnSheet {
    /// Adds the common style `name`; of two with one name the first counts,
    /// as for the cell styles (spec §9.3).
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::MemoryBudgetExceeded`] if it does not fit.
    pub(super) fn add_common(
        &mut self,
        name: String,
        written: Written,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if !self.common.contains_key(&name) {
            self.charge.add(budget, written.bytes(&name))?;
            self.common.insert(name, written);
        }
        Ok(())
    }

    /// Adds the automatic style `name`, as [`add_common`](Self::add_common).
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::MemoryBudgetExceeded`] if it does not fit.
    pub(super) fn add_automatic(
        &mut self,
        name: String,
        written: Written,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if !self.automatic.contains_key(&name) {
            self.charge.add(budget, written.bytes(&name))?;
            self.automatic.insert(name, written);
        }
        Ok(())
    }

    /// The width of each column style that has one, with its parents
    /// (spec §9.3, user decision in 6.14): an automatic style wins over a
    /// common one with its name, and the parent of an automatic style is a
    /// common one (ODF 1.4 Part 3 §16.1, §19.510).
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::MemoryBudgetExceeded`] if the widths do not fit.
    pub(super) fn finish(mut self, budget: &mut MemoryBudget) -> Result<ColumnStyles> {
        let mut styles = ColumnStyles::default();
        let names = self
            .common
            .keys()
            .filter(|name| !self.automatic.contains_key(*name))
            .chain(self.automatic.keys());
        let mut built = Ok(());
        for name in names {
            let width = match self.automatic.get(name) {
                Some(written) => written.width.as_ref().or_else(|| {
                    written
                        .parent
                        .as_deref()
                        .and_then(|parent| self.inherited(parent))
                }),
                None => self.inherited(name),
            };
            if let Some(width) = width {
                built = styles.add(name, width.clone(), budget);
                if built.is_err() {
                    break;
                }
            }
        }
        self.release(budget);
        match built {
            Ok(()) => Ok(styles),
            Err(error) => {
                styles.release(budget);
                Err(error)
            }
        }
    }

    /// The width of the common style `name` or of its nearest parent with
    /// one; the chain stops at a parent that does not exist or that it has
    /// already met (spec §9.3, user decision in 6.11).
    fn inherited(&self, name: &str) -> Option<&Width> {
        let mut met = BTreeSet::new();
        let mut next = Some(name);
        while let Some(name) = next.filter(|name| met.insert(*name)) {
            let written = self.common.get(name)?;
            if let Some(width) = &written.width {
                return Some(width);
            }
            next = written.parent.as_deref();
        }
        None
    }

    /// Gives back to `budget` what the column styles hold.
    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.common.clear();
        self.automatic.clear();
        self.charge.clear(budget);
    }
}

/// The width of each column style that has one, by name, in the Memory
/// Budget for the life of the Reader.
#[derive(Debug, Default)]
pub(super) struct ColumnStyles {
    widths: BTreeMap<String, Width>,
    charge: Charge,
}

impl ColumnStyles {
    fn add(&mut self, name: &str, width: Width, budget: &mut MemoryBudget) -> Result<()> {
        let unreadable = match &width {
            Width::Unreadable(text) => text.len(),
            Width::Pixels(_) => 0,
        };
        self.charge
            .add(budget, name.len() + unreadable + ENTRY_ESTIMATE)?;
        self.widths.insert(name.to_owned(), width);
        Ok(())
    }

    /// The width of the column style `name`, if it has one.
    pub(super) fn width(&self, name: &str) -> Option<&Width> {
        self.widths.get(name)
    }

    /// Gives back to `budget` what the widths hold.
    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.widths.clear();
        self.charge.clear(budget);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Spec §9.3 (Q11; user decision in 6.14): every unit of ODF in pixels
    // at 96 DPI, rounded and capped at 255 characters; the rest unreadable.
    #[test]
    fn lengths_are_pixels_at_96_dpi() {
        assert_eq!(width("2.54cm"), Width::Pixels(96));
        assert_eq!(width(" 0.5in "), Width::Pixels(48));
        assert_eq!(width("0cm"), Width::Pixels(0));
        assert_eq!(width("1000in"), Width::Pixels(1790));
        for text in ["", "cm", "1", "1em", "1%", "-1cm", "1.2.3cm", "1 cm", "1CM"] {
            assert_eq!(width(text), Width::Unreadable(text.to_owned()), "{text:?}");
        }
    }
}
