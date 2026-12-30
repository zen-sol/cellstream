//! The automatic styles that the changed Cells of an ods take (spec §9.6):
//! each a copy of the one that the Cell had, or a child of it if it is a
//! common style, with only the given properties changed (ODF 1.4 Part 3
//! §16.2). They are gathered in a first pass over the rows, since in
//! `content.xml` they come before them.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufReader, Read, Seek};
use std::rc::Rc;

use super::styles::{CellStyles, STYLES};
use super::text_styles::TextStyles;
use super::writer::centimetres;
use super::{
    CONTENT, CSS3T_NS, ENTRY_ESTIMATE, FO_NS, LOEXT_NS, NUMBER_NS, OFFICE_NS, STYLE_NS, SVG_NS,
};
use crate::memory::MemoryBudget;
use crate::number_format::date_kind;
use crate::number_format::ods::{approximate_style, data_style, default_style};
use crate::serial::DateKind;
use crate::style::StyleRegistry;
use crate::style::from_ods::font_face;
use crate::style::ods::{changes, named_font_face};
use crate::xlsx::edit_styles::{Entry, Patch, Tag};
use crate::xml::push_attribute;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{Font, Result, RichText, Style, StyleFidelity, StyleId, TextRun};

/// The prefixes of the styles, those that the new ones use.
const PREFIXES: [(&str, &str); 7] = [
    ("office", OFFICE_NS),
    ("style", STYLE_NS),
    ("fo", FO_NS),
    ("svg", SVG_NS),
    ("number", NUMBER_NS),
    ("css3t", CSS3T_NS),
    ("loext", LOEXT_NS),
];

/// The common style that a Cell without a style has (spec §9.3).
const DEFAULT: &str = "Default";

/// The start of the names of the styles of an Editor, before the number of
/// the save: `cs1-1`, `cs1-N1`, `cs1-T1`, `cs1-F1`.
const NAME: &str = "cs";

const CELL_PROPERTIES: &str = "style:table-cell-properties";

/// The children of a cell style in their order (ODF 1.4 Part 3 §16.2).
const ORDER: [&str; 3] = [
    CELL_PROPERTIES,
    "style:paragraph-properties",
    "style:text-properties",
];

/// The declarations of the [`PREFIXES`] in `text` that `scope` does not make;
/// all of them without a scope.
// shortcut: as `rewrite::declarations`, a part that gives one of them another
// namespace.
pub(super) fn declarations(scope: Option<&Element<'_>>, text: &str) -> String {
    let mut xml = String::new();
    for (prefix, namespace) in PREFIXES {
        let name = format!("{prefix}:");
        let made = scope.is_some_and(|scope| scope.prefix_is(&format!("{name}x"), namespace));
        if !made && (text.contains(&name) || scope.is_none() && prefix == "office") {
            xml.extend([" xmlns:", prefix, "=\"", namespace, "\""]);
        }
    }
    xml
}

/// `name` as the value of an attribute.
fn escaped(name: &str) -> String {
    let mut out = String::new();
    push_attribute(&mut out, name);
    out
}

/// The start tag of `element`, the names with the usual prefixes.
fn tag(element: &Element<'_>) -> Result<Tag> {
    let local = |name: &str| name.rsplit(':').next().unwrap_or(name).to_owned();
    let usual = |name: &str, is: &dyn Fn(&str) -> bool| {
        let found = PREFIXES.iter().find(|(_, namespace)| is(namespace));
        found.map_or_else(
            || name.to_owned(),
            |(prefix, _)| format!("{prefix}:{}", local(name)),
        )
    };
    let name = element.name();
    let name = usual(name, &|namespace| element.is(namespace, &local(name)));
    let attributes = element.raw_attributes()?.into_iter();
    Ok(Tag {
        local: name.clone(),
        name,
        attributes: attributes
            .map(|(key, value)| {
                let key = usual(&key, &|namespace| element.prefix_is(&key, namespace));
                (key, value)
            })
            .collect(),
        inner: String::new(),
    })
}

/// The Style that a Cell ends with.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Look {
    /// The one it has.
    Kept,
    /// The default, without naming it.
    Bare,
    /// The cell style of this name, ready for an attribute.
    Named(Rc<str>),
}

/// Where the Style of a Cell comes from.
#[derive(Debug, Clone, Copy)]
pub(super) struct Origin {
    /// The style that the Cell names.
    pub(super) own: Option<StyleId>,
    /// The default one of its row, or else of its column.
    pub(super) inherited: Option<StyleId>,
    /// What the edits do to it.
    pub(super) patch: Option<Patch>,
}

impl Origin {
    /// The style that the Cell has in the file.
    fn shown(self) -> StyleId {
        self.own.or(self.inherited).unwrap_or(StyleId::DEFAULT)
    }

    fn cleared(self) -> bool {
        self.patch.is_some_and(|patch| patch.cleared)
    }

    /// The style that the new one starts from.
    fn from(self) -> StyleId {
        if self.cleared() {
            StyleId::DEFAULT
        } else {
            self.shown()
        }
    }

    /// The Style of `registry` set over it.
    fn set(self, registry: Option<&StyleRegistry>) -> Option<&Style> {
        let id = self.patch.and_then(|patch| patch.style);
        id.zip(registry).and_then(|(id, registry)| registry.get(id))
    }
}

/// The styles of the file and those that the changed Cells add.
pub(super) struct NewStyles {
    /// What the Reader makes of those of the file.
    pub(super) read: CellStyles,
    /// The automatic cell styles of `content.xml`, with an empty name.
    cells: BTreeMap<String, Entry>,
    /// The automatic column styles of `content.xml`, with an empty name.
    columns: BTreeMap<String, Entry>,
    /// The name of a cell or column style by its text with an empty name.
    ids: HashMap<String, Rc<str>>,
    /// The text of the automatic data styles of `content.xml` by name.
    data: BTreeMap<String, String>,
    /// `styles.xml` has the common style [`DEFAULT`].
    has_default: bool,
    /// The font of each font face of `content.xml` and of `styles.xml`.
    faces: BTreeMap<String, String>,
    common_faces: BTreeMap<String, String>,
    /// The start of the names of the new styles, which nothing in the file
    /// has.
    prefix: String,
    /// The name of the new style by the one it starts from, the Style set over
    /// it and the default Number Format of its date.
    known: HashMap<(StyleId, Option<StyleId>, Option<DateKind>), Rc<str>>,
    /// How many cell styles, data styles and font faces are new.
    counts: [usize; 3],
    new_faces: String,
    new_data: String,
    new_cells: String,
    texts: TextStyles,
}

impl NewStyles {
    /// For the Workbook in `zip`, whose styles are `read`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for a part that cannot
    /// be read, and
    /// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
    /// if the styles do not fit.
    pub(super) fn read<R: Read + Seek>(
        zip: &mut ZipSource<R>,
        read: CellStyles,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let texts = TextStyles::new(&read.font, StyleFidelity::Approximate, String::new());
        let mut styles = Self {
            read,
            cells: BTreeMap::new(),
            columns: BTreeMap::new(),
            ids: HashMap::new(),
            data: BTreeMap::new(),
            has_default: false,
            faces: BTreeMap::new(),
            common_faces: BTreeMap::new(),
            prefix: String::new(),
            known: HashMap::new(),
            counts: [0; 3],
            new_faces: String::new(),
            new_data: String::new(),
            new_cells: String::new(),
            texts,
        };
        let mut last = 0;
        for part in [STYLES, CONTENT] {
            if let Some(entry) = zip.entry(part)? {
                let mut xml = XmlReader::keeping_raw(BufReader::new(entry), part)?;
                last = last.max(styles.read_part(&mut xml, part == CONTENT, budget)?);
                xml.release(budget);
            }
        }
        styles.prefix = format!("{NAME}{}-", last + 1);
        let prefix = format!("{}T", styles.prefix);
        styles.texts = TextStyles::new(&styles.read.font, StyleFidelity::Approximate, prefix);
        Ok(styles)
    }

    /// Reads the styles and the font faces of a part, `content` or
    /// `styles.xml`, and returns the last number after [`NAME`] of a name.
    fn read_part<B: std::io::BufRead>(
        &mut self,
        xml: &mut XmlReader<B, true>,
        content: bool,
        budget: &mut MemoryBudget,
    ) -> Result<u64> {
        let mut last = 0;
        let mut depth = 0_usize;
        let mut automatic = false;
        // The style of `content.xml` being read, and its name.
        let mut open: Option<(String, Entry)> = None;
        loop {
            let inside = match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    if depth == 2 {
                        if element.is(OFFICE_NS, "body") {
                            return Ok(last);
                        }
                        automatic = element.is(OFFICE_NS, "automatic-styles");
                    } else if depth == 3 {
                        let name = element.attribute(Some(STYLE_NS), "name")?;
                        let name = name.map_or_else(String::new, Cow::into_owned);
                        last = last.max(number_of(&name));
                        let family = element.attribute(Some(STYLE_NS), "family")?;
                        let style = element.is(STYLE_NS, "style");
                        let cell = style && family.as_deref() == Some("table-cell");
                        let column = style && family.as_deref() == Some("table-column");
                        if let Some((name, font)) = font_face(&element)? {
                            budget.reserve(name.len() + font.len() + ENTRY_ESTIMATE)?;
                            let faces = if content {
                                &mut self.faces
                            } else {
                                &mut self.common_faces
                            };
                            faces.entry(name).or_insert(font);
                        } else if content && automatic && !name.is_empty() {
                            let tag = tag(&element)?;
                            if cell || column || tag.name.starts_with("number:") {
                                let entry = Entry {
                                    tag,
                                    ..Entry::default()
                                };
                                open = Some((name, entry));
                            }
                        } else if cell && !automatic {
                            self.has_default |= name == DEFAULT;
                        }
                    } else if depth == 4
                        && let Some((_, entry)) = &mut open
                    {
                        entry.children.push(tag(&element)?);
                    }
                    depth > 4
                }
                XmlEvent::End => {
                    depth = depth.saturating_sub(1);
                    if depth == 2
                        && let Some((name, entry)) = open.take()
                    {
                        self.keep(name, entry, budget)?;
                    }
                    depth > 3
                }
                XmlEvent::Text(_) | XmlEvent::Other => depth > 3,
                XmlEvent::Eof => return Ok(last),
            };
            if inside
                && let Some((_, entry)) = &mut open
                && let Some(child) = entry.children.last_mut()
            {
                budget.reserve(xml.raw().len())?;
                child.inner.push_str(&String::from_utf8_lossy(xml.raw()));
            }
        }
    }

    /// Keeps the automatic style `name` of the file, unless one with its name
    /// came first (spec §9.3).
    fn keep(&mut self, name: String, mut entry: Entry, budget: &mut MemoryBudget) -> Result<()> {
        let style = entry.tag.name == "style:style";
        let column = entry.tag.get("style:family") == Some("table-column");
        // The names of one family are not those of another.
        let there = if !style {
            self.data.contains_key(&name)
        } else if column {
            self.columns.contains_key(&name)
        } else {
            self.cells.contains_key(&name)
        };
        if there {
            return Ok(());
        }
        if style {
            entry.tag.set("style:name", Some(""));
        }
        let text = entry.text();
        budget.reserve(3 * (name.len() + text.len()) + 2 * ENTRY_ESTIMATE)?;
        if !style {
            self.data.insert(name, text);
            return Ok(());
        }
        self.ids
            .entry(text)
            .or_insert_with(|| escaped(&name).into());
        let styles = if column {
            &mut self.columns
        } else {
            &mut self.cells
        };
        styles.insert(name, entry);
        Ok(())
    }

    /// The column style that differs from that of a column named `from`, if it
    /// has one, in its width of `pixels`, `None` without a width; `None` if a
    /// column without a style is the same.
    pub(super) fn column(
        &mut self,
        from: Option<&str>,
        pixels: Option<u16>,
        budget: &mut MemoryBudget,
    ) -> Result<Option<Rc<str>>> {
        const PROPERTIES: &str = "style:table-column-properties";
        let own = from.and_then(|name| self.columns.get(name)).cloned();
        let mut entry = own.unwrap_or_else(|| {
            let mut tag = Tag {
                name: "style:style".to_owned(),
                local: "style:style".to_owned(),
                ..Tag::default()
            };
            tag.set("style:name", Some(""));
            tag.set("style:family", Some("table-column"));
            tag.set("style:parent-style-name", from.map(escaped).as_deref());
            Entry {
                tag,
                ..Entry::default()
            }
        });
        let mut properties = entry.child(&[PROPERTIES]).cloned().unwrap_or_else(|| Tag {
            name: PROPERTIES.to_owned(),
            local: PROPERTIES.to_owned(),
            ..Tag::default()
        });
        // A page break before the column is all that a style without a width
        // still says.
        if pixels.is_none() && properties.get("fo:break-before") != Some("page") {
            return Ok(None);
        }
        properties.set("style:column-width", pixels.map(centimetres).as_deref());
        properties.set("style:rel-column-width", None);
        properties.set("style:use-optimal-column-width", None);
        entry.put(&[PROPERTIES], Some(properties), &[PROPERTIES]);
        self.named(entry, budget).map(Some)
    }

    /// The Style of a Cell of `origin`, whose new Value is a date of kind
    /// `date`, and whether that date becomes its serial: a Number Format given
    /// by the caller always wins, and one of another type shows only a
    /// Number, as in the Writer (spec §9.3, §9.6, user decision, D8).
    pub(super) fn look(
        &mut self,
        origin: Origin,
        date: Option<DateKind>,
        registry: Option<&StyleRegistry>,
        budget: &mut MemoryBudget,
    ) -> Result<(Look, bool)> {
        let set = origin.set(registry);
        let given = set.and_then(|style| style.number_format.as_deref());
        // The kind of the date that needs its default Number Format.
        let (mut default, mut serial) = (None, false);
        if let Some(kind) = date {
            let own = self.read.style(origin.from());
            let own = own.and_then(|style| style.number_format.as_deref());
            let is_duration = |kind| kind == DateKind::Duration;
            let format = given.or(own).and_then(date_kind);
            let shows = format.is_some_and(|shown| is_duration(shown) == is_duration(kind));
            match given {
                Some(_) if !shows => serial = true,
                // Spec §5.3.1 (D6): ods cannot hold the format.
                Some(format) if approximate_style(format, "N")?.is_none() => default = Some(kind),
                None if !shows => default = Some(kind),
                _ => {}
            }
        }
        let plain = Style::default();
        let set = set.unwrap_or(&plain);
        let name = if default.is_some() || *set != plain {
            let id = origin.patch.and_then(|patch| patch.style);
            let key = (origin.from(), id, default);
            if let Some(name) = self.known.get(&key) {
                Rc::clone(name)
            } else {
                let name = self.build(origin.from(), set, default, budget)?;
                budget.reserve(2 * ENTRY_ESTIMATE)?;
                self.known.insert(key, Rc::clone(&name));
                name
            }
        } else if !origin.cleared() || origin.shown() == StyleId::DEFAULT {
            return Ok((Look::Kept, serial));
        } else if origin.inherited.is_none() {
            return Ok((Look::Bare, serial));
        } else if self.has_default && !self.cells.contains_key(DEFAULT) {
            DEFAULT.into()
        } else {
            // An automatic style hides the common one.
            let entry = self.base(StyleId::DEFAULT);
            self.named(entry, budget)?
        };
        let shown = self.read.name(origin.shown()).map(escaped);
        let look = if shown.as_deref() == Some(&*name) {
            Look::Kept
        } else {
            Look::Named(name)
        };
        Ok((look, serial))
    }

    /// The `<text:p>` elements of `rich` in a Cell of `origin`: its runs take
    /// what they do not say from the Font that the Cell ends with (spec §9.6).
    pub(super) fn paragraphs(
        &mut self,
        rich: &RichText,
        origin: Origin,
        registry: Option<&StyleRegistry>,
        budget: &mut MemoryBudget,
    ) -> Result<String> {
        let mut cell = Font::of_cell(
            self.read.style(origin.from()).map(|style| &style.font),
            &self.read.font,
        );
        if let Some(style) = origin.set(registry) {
            cell = style.font.over(&cell);
        }
        // The names are those of the font faces.
        let has_fonts = rich.runs().iter().any(|run| run.font.is_some());
        if let Some(name) = cell.name.take().filter(|_| has_fonts) {
            cell.name = Some(self.face(&name, budget)?);
        }
        let mut runs = Vec::with_capacity(rich.runs().len());
        for run in rich.runs() {
            let mut run: TextRun = run.clone();
            if let Some(font) = &mut run.font
                && let Some(name) = font.name.take()
            {
                font.name = Some(self.face(&name, budget)?);
            }
            runs.push(run);
        }
        self.texts
            .paragraphs(&RichText::new(runs), Some(&cell), budget)
    }

    /// The new elements of `office:font-face-decls` and of
    /// `office:automatic-styles`.
    pub(super) fn lists(&self) -> [String; 2] {
        let styles = [&self.new_data, &self.new_cells, self.texts.xml()].concat();
        [self.new_faces.clone(), styles]
    }

    /// The cell style that a change of `from` starts from: a copy of an
    /// automatic one, a child of a common one (user decision, D23).
    fn base(&self, from: StyleId) -> Entry {
        let name = self.read.name(from);
        if let Some(entry) = name.and_then(|name| self.cells.get(name)) {
            return entry.clone();
        }
        let mut tag = Tag {
            name: "style:style".to_owned(),
            local: "style:style".to_owned(),
            ..Tag::default()
        };
        tag.set("style:name", Some(""));
        tag.set("style:family", Some("table-cell"));
        let parent = name.or(self.has_default.then_some(DEFAULT)).map(escaped);
        tag.set("style:parent-style-name", parent.as_deref());
        Entry {
            tag,
            ..Entry::default()
        }
    }

    /// The name of the cell style that differs from `from` in what `set` says
    /// and has the default Number Format of `date`, if there is one.
    fn build(
        &mut self,
        from: StyleId,
        set: &Style,
        date: Option<DateKind>,
        budget: &mut MemoryBudget,
    ) -> Result<Rc<str>> {
        let mut entry = self.base(from);
        let under = self.read.style(from).cloned().unwrap_or_default();
        let mut style = set.clone();
        if let Some(name) = &set.font.name {
            style.font.name = Some(self.face(name, budget)?);
        }
        for (element, attributes) in changes(&style, &under)? {
            if attributes.is_empty() {
                continue;
            }
            let there = entry.child(&[element]).cloned();
            let mut tag = there.unwrap_or_else(|| Tag {
                name: element.to_owned(),
                local: element.to_owned(),
                ..Tag::default()
            });
            let given = |names: &[&str]| attributes.iter().any(|(name, _)| names.contains(name));
            if given(&SIDES.map(|[border, _]| border)) {
                divide_sides(&mut tag);
            }
            // The theme colour that LibreOffice writes beside a colour.
            if given(&["fo:color", "fo:background-color"]) && tag.inner.contains("complex-color") {
                tag.inner.clear();
            }
            for (name, value) in &attributes {
                tag.set(name, value.as_deref());
            }
            entry.put(&[element], Some(tag), &ORDER);
        }
        let number_format = match (date, &style.number_format) {
            (Some(kind), _) => Some(self.data(&|name| Ok(default_style(kind, name)), budget)?),
            (None, Some(format)) => {
                let make = |name: &str| match approximate_style(format, name)? {
                    Some(xml) => Ok(xml),
                    None => data_style("General", name),
                };
                Some(self.data(&make, budget)?)
            }
            (None, None) => None,
        };
        if let Some(name) = number_format {
            entry.tag.set("style:data-style-name", Some(&name));
        }
        self.named(entry, budget)
    }

    /// The name of the cell style `entry`, added if there is none like it.
    fn named(&mut self, mut entry: Entry, budget: &mut MemoryBudget) -> Result<Rc<str>> {
        let text = entry.text();
        if let Some(name) = self.ids.get(&text) {
            return Ok(Rc::clone(name));
        }
        let [cells, ..] = &mut self.counts;
        *cells += 1;
        let name: Rc<str> = format!("{}{cells}", self.prefix).into();
        // The text is in the head too when it is written.
        budget.reserve(4 * text.len() + ENTRY_ESTIMATE)?;
        entry.tag.set("style:name", Some(&name));
        self.new_cells.push_str(&entry.text());
        self.ids.insert(text, Rc::clone(&name));
        Ok(name)
    }

    /// The name of the data style that `make` writes with the name it is
    /// given, added if there is none like it.
    fn data(
        &mut self,
        make: &dyn Fn(&str) -> Result<String>,
        budget: &mut MemoryBudget,
    ) -> Result<String> {
        for (name, text) in &self.data {
            // Those of its sections come before it.
            let sections = (0..).map_while(|k| self.data.get(&format!("{name}P{k}")));
            let sections: String = sections.map(String::as_str).collect();
            if make(name)? == sections + text {
                return Ok(escaped(name));
            }
        }
        let [_, data, _] = &mut self.counts;
        *data += 1;
        let name = format!("{}N{data}", self.prefix);
        let text = make(&name)?;
        budget.reserve(4 * text.len() + ENTRY_ESTIMATE)?;
        self.new_data.push_str(&text);
        self.data.insert(name.clone(), text);
        Ok(name)
    }

    /// The font face of the font `name`, added if `content.xml` has none.
    fn face(&mut self, name: &str, budget: &mut MemoryBudget) -> Result<String> {
        if self.faces.get(name).is_some_and(|font| font == name) {
            return Ok(name.to_owned());
        }
        if let Some((face, _)) = self.faces.iter().find(|(_, font)| *font == name) {
            return Ok(face.clone());
        }
        // One of another font would change for the styles that name it.
        let other = self.common_faces.get(name).is_some_and(|font| font != name);
        let face = if other || self.faces.contains_key(name) {
            let [.., faces] = &mut self.counts;
            *faces += 1;
            format!("{}F{faces}", self.prefix)
        } else {
            name.to_owned()
        };
        let text = named_font_face(&face, name);
        budget.reserve(2 * text.len() + face.len() + name.len() + ENTRY_ESTIMATE)?;
        self.new_faces.push_str(&text);
        self.faces.insert(face.clone(), name.to_owned());
        Ok(face)
    }
}

/// The attributes of the line of each side and of its widths.
const SIDES: [[&str; 2]; 4] = [
    ["fo:border-top", "style:border-line-width-top"],
    ["fo:border-bottom", "style:border-line-width-bottom"],
    ["fo:border-left", "style:border-line-width-left"],
    ["fo:border-right", "style:border-line-width-right"],
];

/// Writes the four sides of `tag` one by one, where it has them in one
/// attribute (ODF 1.4 Part 3 §20.183, §20.256).
fn divide_sides(tag: &mut Tag) {
    let [borders, widths] = [
        SIDES.map(|[border, _]| border),
        SIDES.map(|[_, width]| width),
    ];
    for (all, sides) in [("fo:border", borders), ("style:border-line-width", widths)] {
        let Some(value) = tag.get(all).map(str::to_owned) else {
            continue;
        };
        tag.set(all, None);
        for name in sides {
            if tag.get(name).is_none() {
                tag.set(name, Some(&value));
            }
        }
    }
}

/// The number that `name` has after [`NAME`], 0 without one.
fn number_of(name: &str) -> u64 {
    let rest = name.strip_prefix(NAME).unwrap_or_default();
    let end = rest.find(|c: char| !c.is_ascii_digit());
    let digits = rest.get(..end.unwrap_or(rest.len())).unwrap_or_default();
    digits.parse::<u32>().map_or(0, u64::from)
}
