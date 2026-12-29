//! The cell styles of an ods: the default style and the common styles of
//! `styles.xml`, with their inheritance (ODF 1.4 Part 3 §16.2, §16.4; spec
//! §5.3, §9.3).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Seek};
use std::sync::Arc;

use super::columns::{ColumnSheet, Written};
use super::parents::Parents;
use super::{ENTRY_ESTIMATE, OFFICE_NS, STYLE_NS, corrupt};
use crate::columns::DigitWidth;
use crate::memory::{Charge, MemoryBudget};
use crate::number_format::from_ods::DataStyles;
use crate::style::from_ods::{Properties, TextStyle, font_face};
use crate::style::{difference, with_neutrals};
use crate::xml_reader::{Element, OwnedElement, XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{Font, Location, Result, Style, StyleId};

/// The part with the common styles (ODF 1.4 Part 3 §3.1.3.3).
pub(super) const STYLES: &str = "styles.xml";

/// Bytes accounted for one resolved style besides its strings.
const PROPERTIES_ESTIMATE: usize = size_of::<Properties>() + ENTRY_ESTIMATE;

/// The Styles of the cell styles of an ods, each holding what differs from
/// the default of the Workbook, and the [`StyleId`] of each by name.
#[derive(Debug, Default)]
pub(super) struct CellStyles {
    /// The default of the Workbook first, as [`StyleId`] 0.
    styles: Vec<Style>,
    ids: BTreeMap<String, StyleId>,
    /// The strings and `ids` in the Memory Budget, for the life of the
    /// Reader.
    charge: Charge,
    /// The capacity of `styles` in the Memory Budget.
    styles_charge: Charge,
    /// The whole Font of the default of the Workbook: for Excel its name and
    /// its size are those of the Normal font (`normal-font-*.ods`).
    pub(super) font: Font,
    /// The text styles, those of the `text:span`, by name.
    texts: BTreeMap<String, Arc<TextStyle>>,
}

/// The cell styles while the package opens: the common styles of
/// `styles.xml` with their parents resolved, then the automatic styles of
/// `content.xml`, which [`Tables`](super::reader) reads in its pass.
#[derive(Default)]
pub(super) struct StyleSheet {
    /// The font family of each `style:font-face` (§16.23) by name, of both
    /// parts.
    faces: BTreeMap<String, String>,
    /// The data styles (§16.29) of both parts, in their own charge.
    data_styles: DataStyles,
    /// The properties of `style:default-style` (§16.4).
    base: Properties,
    /// Each common style with its parents: its properties and data style.
    common: BTreeMap<String, (Properties, Option<String>)>,
    /// Each automatic style of `content.xml`, as `common`, in the order of
    /// the file.
    automatic: Vec<(String, Properties, Option<String>)>,
    /// The names in `automatic`.
    automatic_names: BTreeSet<String>,
    /// Each common text style (the family `text`) with its parents.
    common_texts: BTreeMap<String, Properties>,
    /// Each automatic text style.
    texts: BTreeMap<String, Arc<TextStyle>>,
    /// The names of the font faces of `content.xml` in `faces`.
    content_faces: BTreeSet<String>,
    /// The column styles of both parts, in their own charge.
    columns: ColumnSheet,
    /// What `faces`, `common`, `automatic_names`, `common_texts`, `texts`,
    /// `content_faces` and the strings of `automatic` hold in the Memory
    /// Budget.
    charge: Charge,
    /// The capacity of `automatic` in the Memory Budget.
    automatic_charge: Charge,
}

/// An automatic cell or text style whose elements of properties are being
/// read.
pub(super) struct Automatic {
    name: String,
    properties: Properties,
    data_style: Option<String>,
}

impl StyleSheet {
    /// Reads the cell styles of `styles.xml`; a package without it has only
    /// the default Style.
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::Corrupt`] for a part that is not well formed or
    /// with another root, [`crate::ErrorKind::MemoryBudgetExceeded`] if the
    /// styles do not fit, [`crate::ErrorKind::Io`] if reading fails.
    pub(super) fn read<R: Read + Seek>(
        zip: &mut ZipSource<R>,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let mut common = Common::default();
        let read = match zip.entry(STYLES)? {
            Some(entry) => {
                let mut xml = XmlReader::new(BufReader::new(entry), STYLES);
                let read = common.parse(&mut xml, budget);
                xml.release(budget);
                read
            }
            None => Ok(()),
        };
        let resolved = read.and_then(|()| common.resolve_all(budget));
        common.charge.clear(budget);
        common.elements_charge.clear(budget);
        if resolved.is_err() {
            common.data_styles.release(budget);
            common.columns.release(budget);
        }
        resolved.map_err(|error| error.at_part(STYLES))
    }

    /// Adds the font face `element` of `content.xml`, if it is one: it wins
    /// over one of `styles.xml` with its name, and the first of
    /// `content.xml` counts (ODF 1.4 Part 3 §16.1, spec §9.3).
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::Corrupt`] for attributes that are not well
    /// formed, [`crate::ErrorKind::MemoryBudgetExceeded`] if it does not
    /// fit.
    pub(super) fn add_face(
        &mut self,
        element: &Element<'_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if let Some((name, family)) = font_face(element)?
            && !self.content_faces.contains(&name)
        {
            // The family it replaces stays counted until the release.
            self.charge
                .add(budget, 2 * name.len() + family.len() + 2 * ENTRY_ESTIMATE)?;
            self.content_faces.insert(name.clone());
            self.faces.insert(name, family);
        }
        Ok(())
    }

    /// The data styles, for the automatic ones of `content.xml`.
    pub(super) fn data_styles(&mut self) -> &mut DataStyles {
        &mut self.data_styles
    }

    /// The column styles, for the automatic ones of `content.xml`.
    pub(super) fn columns(&mut self) -> &mut ColumnSheet {
        &mut self.columns
    }

    /// Takes the column styles, which [`finish`](Self::finish) does not
    /// build.
    pub(super) fn take_columns(&mut self) -> ColumnSheet {
        std::mem::take(&mut self.columns)
    }

    /// The automatic cell style that `element`, a `style:style` of the
    /// family `table-cell` in `office:automatic-styles` that the caller
    /// checked, opens if it has a name: a copy of its common parent, or of
    /// the default style for a parent that does not exist (spec §9.3).
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::Corrupt`] for attributes that are not well
    /// formed.
    pub(super) fn open_automatic(&self, element: &Element<'_>) -> Result<Option<Automatic>> {
        let Some(name) = element.attribute(Some(STYLE_NS), "name")? else {
            return Ok(None);
        };
        // §19.510: the parent is a common style.
        let parent = element
            .attribute(Some(STYLE_NS), "parent-style-name")?
            .and_then(|parent| self.common.get(parent.as_ref()));
        let data_style = element.attribute(Some(STYLE_NS), "data-style-name")?;
        let (properties, inherited) = parent.map_or((&self.base, None), |(properties, data)| {
            (properties, data.as_ref())
        });
        Ok(Some(Automatic {
            name: name.into_owned(),
            properties: properties.clone(),
            data_style: data_style
                .map(Cow::into_owned)
                .or_else(|| inherited.cloned()),
        }))
    }

    /// As [`open_automatic`](Self::open_automatic), for a `style:style` of the
    /// family `text`; without a parent it says nothing.
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::Corrupt`] for attributes that are not well
    /// formed.
    pub(super) fn open_text(&self, element: &Element<'_>) -> Result<Option<Automatic>> {
        let Some(name) = element.attribute(Some(STYLE_NS), "name")? else {
            return Ok(None);
        };
        let parent = element
            .attribute(Some(STYLE_NS), "parent-style-name")?
            .and_then(|parent| self.common_texts.get(parent.as_ref()));
        Ok(Some(Automatic {
            name: name.into_owned(),
            properties: parent.cloned().unwrap_or_else(Properties::of_text),
            data_style: None,
        }))
    }

    /// Adds the text style `automatic`, whose elements are all read, unless
    /// one with its name came first, as for a cell style.
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::MemoryBudgetExceeded`] if it does not fit.
    pub(super) fn add_text(
        &mut self,
        automatic: Automatic,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if !self.texts.contains_key(&automatic.name) {
            let style = automatic.properties.text_style();
            self.charge
                .add(budget, text_bytes(&automatic.name, &style))?;
            self.texts.insert(automatic.name, Arc::new(style));
        }
        Ok(())
    }

    /// Applies the element of properties `element` to `automatic`.
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::Corrupt`] for attributes that are not well
    /// formed.
    pub(super) fn apply(&self, automatic: &mut Automatic, element: &Element<'_>) -> Result<()> {
        automatic.properties.apply(element, &self.faces)
    }

    /// Adds `automatic`, whose elements are all read, unless an automatic
    /// style with its name came first (ODF 1.4 Part 3 §19.502.2: one name
    /// per family; spec §9.3, user decision in 6.25).
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::MemoryBudgetExceeded`] if it does not fit.
    pub(super) fn add_automatic(
        &mut self,
        automatic: Automatic,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if self.automatic_names.contains(&automatic.name) {
            return Ok(());
        }
        let data = automatic.data_style.as_ref().map_or(0, String::len);
        self.charge
            .add(budget, 2 * automatic.name.len() + data + ENTRY_ESTIMATE)?;
        let name = automatic.name.clone();
        self.automatic_charge.push(
            &mut self.automatic,
            (automatic.name, automatic.properties, automatic.data_style),
            budget,
        )?;
        self.automatic_names.insert(name);
        Ok(())
    }

    /// The Styles of all the cell styles, each holding what differs from the
    /// default of the Workbook: the default style with "Default" (spec
    /// §9.3). An automatic style wins over a common one with its name, as a
    /// reference looks in its own file first (ODF 1.4 Part 3 §16.1).
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::MemoryBudgetExceeded`] if the Styles do not fit.
    pub(super) fn finish(mut self, budget: &mut MemoryBudget) -> Result<CellStyles> {
        let built = self.build(budget).and_then(|mut styles| {
            let added = self.build_texts(&mut styles, budget);
            if added.is_err() {
                styles.charge.clear(budget);
                styles.styles_charge.clear(budget);
            }
            added.map(|()| styles)
        });
        self.release(budget);
        built
    }

    /// Gives `styles` the text styles, where an automatic one wins too.
    fn build_texts(&mut self, styles: &mut CellStyles, budget: &mut MemoryBudget) -> Result<()> {
        styles.texts = std::mem::take(&mut self.texts);
        for (name, properties) in &self.common_texts {
            if !styles.texts.contains_key(name) {
                let style = Arc::new(properties.text_style());
                styles.texts.insert(name.clone(), style);
            }
        }
        let bytes = styles.texts.iter();
        let bytes = bytes.map(|(name, style)| text_bytes(name, style)).sum();
        styles.charge.add(budget, bytes)
    }

    fn build(&self, budget: &mut MemoryBudget) -> Result<CellStyles> {
        // In ods an absent vertical alignment is `automatic` (spec §5.3).
        let default = with_neutrals(
            self.common.get("Default").map_or_else(
                || self.style(&self.base, None),
                |(properties, data)| self.style(properties, data.as_deref()),
            ),
            None,
        );
        let mut styles = CellStyles::default();
        styles
            .styles_charge
            .push(&mut styles.styles, Style::default(), budget)?;
        let name = default.font.name.as_ref();
        if let Err(error) = styles.charge.add(budget, name.map_or(0, String::len)) {
            styles.styles_charge.clear(budget);
            return Err(error);
        }
        styles.font = default.font.clone();
        let entries = self
            .common
            .iter()
            .map(|(name, (properties, data))| (name, properties, data))
            .chain(
                self.automatic
                    .iter()
                    .map(|(name, properties, data)| (name, properties, data)),
            );
        for (name, properties, data) in entries {
            let style = difference(self.style(properties, data.as_deref()), &default);
            if let Err(error) = styles.push(name, style, budget) {
                styles.charge.clear(budget);
                styles.styles_charge.clear(budget);
                return Err(error);
            }
        }
        Ok(styles)
    }

    /// The full Style of `properties` with the Number Format of the data
    /// style `data_style`: General without one, or for one that is missing
    /// (spec §5.3.1).
    fn style(&self, properties: &Properties, data_style: Option<&str>) -> Style {
        let mut style = properties.style();
        style.number_format = Some(match data_style {
            Some(name) => self.data_styles.number_format(name),
            None => "General".to_owned(),
        });
        style
    }

    /// Gives back to `budget` what the style sheet holds.
    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.common.clear();
        self.automatic.clear();
        self.automatic_names.clear();
        self.common_texts.clear();
        self.texts.clear();
        self.charge.clear(budget);
        self.automatic_charge.clear(budget);
        self.data_styles.release(budget);
        self.columns.release(budget);
    }
}

impl CellStyles {
    /// The digits of the Normal font, for the column widths.
    pub(super) fn digit(&self) -> DigitWidth {
        DigitWidth::of_font(&self.font)
    }

    /// The text style `name`; none if it does not exist.
    pub(super) fn text(&self, name: &str) -> Option<&Arc<TextStyle>> {
        self.texts.get(name)
    }

    /// Adds the Style of the cell style `name` as the next [`StyleId`].
    fn push(&mut self, name: &str, style: Style, budget: &mut MemoryBudget) -> Result<()> {
        let strings = style.font.name.as_ref().map_or(0, String::len)
            + style.number_format.as_ref().map_or(0, String::len)
            + name.len();
        self.charge.add(budget, strings + ENTRY_ESTIMATE)?;
        let index = u32::try_from(self.styles.len()).unwrap_or(u32::MAX);
        self.styles_charge.push(&mut self.styles, style, budget)?;
        self.ids.insert(name.to_owned(), StyleId::from_index(index));
        Ok(())
    }

    /// The Style `id`, the default for an id that names none (spec §8.4).
    pub(super) fn style(&self, id: StyleId) -> Option<&Style> {
        id.index().and_then(|index| self.styles.get(index))
    }

    /// The name of the cell style `id`, none for the default.
    pub(super) fn name(&self, id: StyleId) -> Option<&str> {
        let mut names = self.ids.iter();
        names
            .find(|(_, found)| **found == id)
            .map(|(name, _)| name.as_str())
    }

    /// The capacity of the list of Styles.
    #[cfg(test)]
    pub(super) fn capacity(&self) -> usize {
        self.styles.capacity()
    }

    /// The [`StyleId`] of the cell style `name`, the default for a style
    /// that does not exist (spec §9.3).
    pub(super) fn id(&self, name: &str) -> StyleId {
        self.ids.get(name).copied().unwrap_or(StyleId::DEFAULT)
    }
}

/// The cell styles of `styles.xml` as written: the elements of properties
/// of each, kept until all are read, because a parent can come after its
/// child.
#[derive(Default)]
struct Common {
    /// The font family of each `style:font-face` (§16.23) by name.
    faces: BTreeMap<String, String>,
    /// The elements of properties of `style:default-style` (§16.4).
    default: Vec<OwnedElement>,
    /// Whether a `style:default-style` of the cells was read: only the
    /// first counts (spec §9.3, user decision in 6.25).
    default_read: bool,
    /// Each `style:style` of the family `table-cell`, by name.
    named: BTreeMap<String, Named>,
    /// Each one of the family `text`, by name.
    texts: BTreeMap<String, Named>,
    /// The data styles (§16.29), in their own charge.
    data_styles: DataStyles,
    /// The column styles, in their own charge.
    columns: ColumnSheet,
    /// What these hold in the Memory Budget.
    charge: Charge,
    /// The capacity of the elements of the style being read.
    elements_charge: Charge,
}

/// Adds to `faces` the font face `element`, if it is one, charged to
/// `charge`; the first with a name counts.
///
/// # Errors
///
/// [`crate::ErrorKind::Corrupt`] for attributes that are not well formed,
/// [`crate::ErrorKind::MemoryBudgetExceeded`] if it does not fit.
fn add_face(
    faces: &mut BTreeMap<String, String>,
    charge: &mut Charge,
    element: &Element<'_>,
    budget: &mut MemoryBudget,
) -> Result<()> {
    if let Some((name, family)) = font_face(element)? {
        charge.add(budget, name.len() + family.len() + ENTRY_ESTIMATE)?;
        faces.entry(name).or_insert(family);
    }
    Ok(())
}

/// The bytes accounted for the text style `name`, `style`.
fn text_bytes(name: &str, style: &TextStyle) -> usize {
    name.len() + style.bytes() + ENTRY_ESTIMATE
}

/// A common cell or text style as written.
struct Named {
    parent: Option<String>,
    /// `style:data-style-name` (§19.473.3).
    data_style: Option<String>,
    elements: Vec<OwnedElement>,
}

/// The style whose elements of properties are being read.
enum Open {
    Default,
    Named(String, Named),
    Text(String, Named),
    /// A column style (spec §9.3, Q11).
    Column(String, Written),
    /// A style that does not count: of another family, without a name, or
    /// repeating a name.
    Skipped,
}

impl Common {
    fn parse<B: BufRead>(
        &mut self,
        xml: &mut XmlReader<B>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut depth = 0_usize;
        // The element open at depth 2 is `office:font-face-decls`,
        // `office:styles` or `office:automatic-styles`.
        let mut in_faces = false;
        let mut in_styles = false;
        let mut in_automatic = false;
        let mut open: Option<Open> = None;
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    match depth {
                        1 if !element.is(OFFICE_NS, "document-styles") => {
                            return Err(corrupt(
                                Location::in_part(STYLES),
                                "the root is not document-styles",
                            ));
                        }
                        2 => {
                            in_faces = element.is(OFFICE_NS, "font-face-decls");
                            in_styles = element.is(OFFICE_NS, "styles");
                            in_automatic = element.is(OFFICE_NS, "automatic-styles");
                        }
                        3 if in_faces => {
                            add_face(&mut self.faces, &mut self.charge, &element, budget)?;
                        }
                        // §16.2 style:style, §16.4 style:default-style,
                        // §19.480 style:family.
                        3 if in_styles => {
                            // §16.29 a data style, read to its end.
                            if let Some(opening) = DataStyles::opening(&element)? {
                                self.data_styles.read(opening, xml, budget)?;
                                depth -= 1;
                                continue;
                            }
                            open = Some(self.open(&element)?);
                        }
                        // §3.15.3: the automatic styles of `styles.xml` are
                        // for its own styles, but LibreOffice cites their
                        // data styles from `content.xml` (spec §9.3, user
                        // decision in 6.15); the other ones do not count.
                        3 if in_automatic => {
                            if let Some(opening) = DataStyles::opening(&element)? {
                                self.data_styles.read(opening, xml, budget)?;
                                depth -= 1;
                            }
                        }
                        4 => {
                            let elements = match open.as_mut() {
                                Some(Open::Default) => Some(&mut self.default),
                                Some(Open::Named(_, named) | Open::Text(_, named)) => {
                                    Some(&mut named.elements)
                                }
                                Some(Open::Column(_, written)) => {
                                    written.child(&element)?;
                                    None
                                }
                                Some(Open::Skipped) | None => None,
                            };
                            if let Some(elements) = elements {
                                let owned = element.to_owned_element()?;
                                self.charge.add(budget, owned.bytes())?;
                                self.elements_charge.push(elements, owned, budget)?;
                            }
                        }
                        _ => {}
                    }
                }
                XmlEvent::End => {
                    match depth {
                        2 => {
                            in_faces = false;
                            in_styles = false;
                            in_automatic = false;
                        }
                        3 => self.close(open.take(), budget)?,
                        _ => {}
                    }
                    depth = depth.saturating_sub(1);
                }
                XmlEvent::Eof => return Ok(()),
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
    }

    /// Adds the style `open`, whose elements are all read.
    fn close(&mut self, open: Option<Open>, budget: &mut MemoryBudget) -> Result<()> {
        // The elements of the closed style are final: their capacity joins
        // what the styles hold.
        let elements = self.elements_charge.bytes();
        self.elements_charge.clear(budget);
        self.charge.add(budget, elements)?;
        let (family, name, named) = match open {
            Some(Open::Named(name, named)) => (&mut self.named, name, named),
            Some(Open::Text(name, named)) => (&mut self.texts, name, named),
            Some(Open::Column(name, written)) => {
                return self.columns.add_common(name, written, budget);
            }
            Some(Open::Default) => {
                self.default_read = true;
                return Ok(());
            }
            Some(Open::Skipped) | None => return Ok(()),
        };
        let strings = [&named.parent, &named.data_style].into_iter().flatten();
        let strings = strings.map(String::len).sum::<usize>();
        self.charge
            .add(budget, name.len() + strings + ENTRY_ESTIMATE)?;
        family.insert(name, named);
        Ok(())
    }

    /// The Styles of the default and of the common styles, each with its
    /// parents resolved.
    fn resolve_all(&mut self, budget: &mut MemoryBudget) -> Result<StyleSheet> {
        let mut sheet = StyleSheet::default();
        for element in &self.default {
            sheet.base.apply(element, &self.faces)?;
        }
        sheet.base.forget_wrap();
        let mut resolved = BTreeMap::new();
        for name in self.named.keys() {
            self.resolve(&self.named, name, &sheet.base, &mut resolved)?;
        }
        let mut texts = BTreeMap::new();
        for name in self.texts.keys() {
            self.resolve(&self.texts, name, &Properties::of_text(), &mut texts)?;
        }
        for (name, found) in texts {
            if let Err(error) = sheet.charge.add(budget, name.len() + PROPERTIES_ESTIMATE) {
                sheet.charge.clear(budget);
                return Err(error);
            }
            sheet.common_texts.insert(name.to_owned(), found.properties);
        }
        for (name, found) in resolved {
            let data = found.data_style.map(str::to_owned);
            let bytes = name.len() + data.as_ref().map_or(0, String::len) + PROPERTIES_ESTIMATE;
            if let Err(error) = sheet.charge.add(budget, bytes) {
                sheet.charge.clear(budget);
                return Err(error);
            }
            sheet
                .common
                .insert(name.to_owned(), (found.properties, data));
        }
        let faces = self
            .faces
            .iter()
            .map(|(name, family)| name.len() + family.len() + ENTRY_ESTIMATE)
            .sum();
        if let Err(error) = sheet.charge.add(budget, faces) {
            sheet.charge.clear(budget);
            return Err(error);
        }
        sheet.faces = std::mem::take(&mut self.faces);
        sheet.data_styles = std::mem::take(&mut self.data_styles);
        sheet.columns = std::mem::take(&mut self.columns);
        Ok(sheet)
    }

    /// The style that `element`, a child of `office:styles`, opens.
    fn open(&self, element: &Element<'_>) -> Result<Open> {
        let family = element.attribute(Some(STYLE_NS), "family")?;
        if family.as_deref() == Some("table-column") && element.is(STYLE_NS, "style") {
            return Ok(Written::open(element)?
                .map_or(Open::Skipped, |(name, written)| Open::Column(name, written)));
        }
        let text = family.as_deref() == Some("text") && element.is(STYLE_NS, "style");
        if !text && family.as_deref() != Some("table-cell") {
            return Ok(Open::Skipped);
        }
        let named = if text { &self.texts } else { &self.named };
        if element.is(STYLE_NS, "default-style") {
            // Spec §9.3 (user decision in 6.25): the first one wins.
            return Ok(if self.default_read {
                Open::Skipped
            } else {
                Open::Default
            });
        }
        if !element.is(STYLE_NS, "style") {
            return Ok(Open::Skipped);
        }
        match element.attribute(Some(STYLE_NS), "name")? {
            // ODF 1.4 Part 3 §19.502.2: one name per family; the first wins
            // (my choice).
            Some(name) if !named.contains_key(name.as_ref()) => {
                let parent = element
                    .attribute(Some(STYLE_NS), "parent-style-name")?
                    .map(Cow::into_owned);
                let data_style = element
                    .attribute(Some(STYLE_NS), "data-style-name")?
                    .map(Cow::into_owned);
                let named = Named {
                    parent,
                    data_style,
                    elements: Vec::new(),
                };
                let open = if text { Open::Text } else { Open::Named };
                Ok(open(name.into_owned(), named))
            }
            _ => Ok(Open::Skipped),
        }
    }

    /// The properties of the common style `name` of `family` with its
    /// [`Parents`], from `base` on, into `resolved`.
    fn resolve<'a>(
        &self,
        family: &'a BTreeMap<String, Named>,
        name: &'a str,
        base: &Properties,
        resolved: &mut BTreeMap<&'a str, Resolved<'a>>,
    ) -> Result<()> {
        if resolved.contains_key(name) {
            return Ok(());
        }
        let mut parents = Parents::new(name, |link| {
            family
                .get(link)?
                .parent
                .as_deref()
                .filter(|parent| family.contains_key(*parent))
        });
        let mut chain = Vec::new();
        let mut start = base;
        let mut data_style = None;
        for link in &mut parents {
            // A style on a cycle has another chain from each of its
            // members: its properties do not stand for its parents.
            if let Some(found) = resolved.get(link).filter(|found| !found.cyclic) {
                start = &found.properties;
                data_style = found.data_style;
                break;
            }
            chain.push(link);
        }
        // The style met again, which ends a cycle.
        let again = parents.again();
        let mut properties = start.clone();
        let mut links = Vec::with_capacity(chain.len());
        for (position, link) in chain.iter().enumerate().rev() {
            if let Some(named) = family.get(*link) {
                for element in &named.elements {
                    properties.apply(element, &self.faces)?;
                }
                // Spec §9.3 (user decision in 6.11): inherited.
                data_style = named.data_style.as_deref().or(data_style);
            }
            // Without a cycle, each parent of the chain is resolved too.
            if again.is_none() && position > 0 {
                links.push((*link, properties.clone(), data_style));
            }
        }
        for (link, properties, data_style) in links {
            resolved.entry(link).or_insert(Resolved {
                properties,
                data_style,
                cyclic: false,
            });
        }
        let cyclic = again == Some(name);
        resolved.insert(
            name,
            Resolved {
                properties,
                data_style,
                cyclic,
            },
        );
        Ok(())
    }
}

/// The properties and the data style of a common style with its parents,
/// and whether the style is on a cycle of parents.
struct Resolved<'a> {
    properties: Properties,
    data_style: Option<&'a str>,
    cyclic: bool,
}
