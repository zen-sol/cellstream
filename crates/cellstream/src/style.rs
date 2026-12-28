//! The Style of a Cell and the deduplicated registry of the Writers.

use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::memory::MemoryBudget;
use crate::{Error, ErrorKind, Location, Result};

/// The longest font name, in characters, of xls ([MS-XLS] 2.5.240, 2.4.122
/// Font.fontName) and of xlsx ([MS-OI29500] 2.1.711, Part 1 §18.8.29): 31.
pub(crate) const MAX_FONT_NAME: usize = 31;

/// The highest indent of every File Format ([MS-XLS] 2.5.108 `extType`
/// 0x000F; spec §5.3): Excel does not open an xls with a higher one.
pub(crate) const MAX_INDENT: u8 = 250;

/// The rotation and the vertical text of the one field of xls ([MS-XLS]
/// 2.5.289 `trot`) and xlsx ([ECMA-376-1] §18.8.1 `textRotation`): 0 to 90
/// counterclockwise, 91 to 180 clockwise as -1 to -90, 255 vertical text
/// without rotation; any other value leaves both absent (spec §5.3).
pub(crate) fn rotation_field(field: u32) -> (Option<i16>, Option<bool>) {
    match i16::try_from(field) {
        Ok(up @ 0..=90) => (Some(up), Some(false)),
        Ok(down @ 91..=180) => (Some(90 - down), Some(false)),
        Ok(255) => (None, Some(true)),
        _ => (None, None),
    }
}

pub(crate) mod cell_formats;
pub(crate) mod from_ods;
pub(crate) mod ods;

/// The look of a Cell: font, fill, borders, alignment, protection and Number
/// Format.
///
/// Every attribute is optional: `None` means the default of the File Format.
/// A Style read from a file holds only the attributes that differ from that
/// default.
///
/// # Examples
///
/// ```
/// use cellstream::{BorderStyle, Borders, Color, HAlign, Style};
///
/// let mut header = Style::default();
/// header.font.bold = Some(true);
/// header.fill = Some(Color::rgb(0xDD, 0xEB, 0xF7));
/// header.borders = Borders::all(BorderStyle::Thin, None);
/// header.h_align = Some(HAlign::Center);
/// header.number_format = Some("0.00%".into());
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Style {
    /// The font.
    pub font: Font,
    /// A solid fill colour.
    pub fill: Option<Color>,
    /// The borders, side by side.
    pub borders: Borders,
    /// The horizontal alignment.
    pub h_align: Option<HAlign>,
    /// The vertical alignment.
    pub v_align: Option<VAlign>,
    /// Wraps the text on more lines.
    pub wrap_text: Option<bool>,
    /// Shrinks the text to fit the column.
    pub shrink_to_fit: Option<bool>,
    /// The rotation of the text in degrees, from -90 to 90.
    pub rotation: Option<i16>,
    /// Stacks the letters of the text vertically. It cannot be combined with
    /// a rotation other than 0.
    pub vertical_text: Option<bool>,
    /// Locks the Cell when the Sheet is protected.
    pub locked: Option<bool>,
    /// Hides the Formula when the Sheet is protected.
    pub hidden: Option<bool>,
    /// The Number Format, in Excel syntax (for example `0.00%`).
    pub number_format: Option<String>,
    /// The levels of indent of the text, from 0 to 250.
    pub indent: Option<u8>,
}

impl Style {
    /// This Style with what it does not say taken from `under`, the one set
    /// before it (spec §9.6). A rotation and a vertical text take each other
    /// away: xls and xlsx have one field for both.
    pub(crate) fn over(&self, under: &Self) -> Self {
        let (mut rotation, mut vertical_text) = (self.rotation, self.vertical_text);
        if rotation.is_some_and(|degrees| degrees != 0) {
            vertical_text = Some(false);
        } else if vertical_text == Some(true) {
            rotation = Some(0);
        }
        let (borders, below) = (&self.borders, &under.borders);
        Self {
            font: self.font.over(&under.font),
            fill: self.fill.or(under.fill),
            borders: Borders {
                top: borders.top.or(below.top),
                right: borders.right.or(below.right),
                bottom: borders.bottom.or(below.bottom),
                left: borders.left.or(below.left),
                diagonal: borders.diagonal.or(below.diagonal),
            },
            h_align: self.h_align.or(under.h_align),
            v_align: self.v_align.or(under.v_align),
            wrap_text: self.wrap_text.or(under.wrap_text),
            shrink_to_fit: self.shrink_to_fit.or(under.shrink_to_fit),
            rotation: rotation.or(under.rotation),
            vertical_text: vertical_text.or(under.vertical_text),
            locked: self.locked.or(under.locked),
            hidden: self.hidden.or(under.hidden),
            number_format: self
                .number_format
                .as_ref()
                .or(under.number_format.as_ref())
                .cloned(),
            indent: self.indent.or(under.indent),
        }
    }
}

/// The font of a [`Style`].
///
/// # Examples
///
/// ```
/// use cellstream::{Color, Font, Underline};
///
/// let mut font = Font::default();
/// font.name = Some("Arial".into());
/// font.size = Some(12.0);
/// font.underline = Some(Underline::Double);
/// font.color = Some(Color::rgb(0xC0, 0, 0));
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Font {
    /// The name of the font family.
    pub name: Option<String>,
    /// The size in points; finite and greater than 0.
    pub size: Option<f64>,
    /// Bold.
    pub bold: Option<bool>,
    /// Italic.
    pub italic: Option<bool>,
    /// The underline.
    pub underline: Option<Underline>,
    /// Strikethrough.
    pub strikethrough: Option<bool>,
    /// The colour of the text.
    pub color: Option<Color>,
    /// Superscript or subscript.
    pub script: Option<Script>,
}

impl Font {
    /// This Font with what it does not say taken from `under`.
    pub(crate) fn over(&self, under: &Self) -> Self {
        Self {
            name: self.name.as_ref().or(under.name.as_ref()).cloned(),
            size: self.size.or(under.size),
            bold: self.bold.or(under.bold),
            italic: self.italic.or(under.italic),
            underline: self.underline.or(under.underline),
            strikethrough: self.strikethrough.or(under.strikethrough),
            color: self.color.or(under.color),
            script: self.script.or(under.script),
        }
    }

    /// The whole Font of a Cell whose Style has the Font `style`, in a Workbook
    /// whose default Style has the whole Font `default`.
    pub(crate) fn of_cell(style: Option<&Self>, default: &Self) -> Self {
        // shortcut: a Cell not underlined, or on the line, in a Workbook whose
        // default is not, counts as the default, which is what its Style says
        // too; when `Style` can tell the two apart (spec §5.3).
        style.map_or_else(|| default.clone(), |font| font.over(default))
    }

    /// The Font of a run as its Cell gives it (spec §5.1): what of `self`,
    /// the whole Font of the run in the file, differs from `cell`, the whole
    /// Font of the Cell; none if nothing does. What the Cell has and the run
    /// has not needs a value: no underline, no script, and the automatic
    /// colour, which Excel shows black.
    pub(crate) fn of_run(mut self, cell: &Self) -> Option<Self> {
        if cell.underline.is_some() {
            self.underline.get_or_insert(Underline::None);
        }
        if cell.script.is_some() {
            self.script.get_or_insert(Script::Baseline);
        }
        if cell.color.is_some() {
            self.color.get_or_insert(Color::rgb(0, 0, 0));
        }
        let font = font_difference(self, cell);
        (font != Self::default()).then_some(font)
    }
}

/// The borders of a [`Style`], one per side.
///
/// # Examples
///
/// ```
/// use cellstream::{Border, BorderStyle, Borders};
///
/// let mut borders = Borders::default();
/// borders.bottom = Some(Border::new(BorderStyle::Double, None));
/// assert_eq!(borders.top, None);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Borders {
    /// The top border.
    pub top: Option<Border>,
    /// The right border.
    pub right: Option<Border>,
    /// The bottom border.
    pub bottom: Option<Border>,
    /// The left border.
    pub left: Option<Border>,
    /// The diagonal lines across the Cell.
    pub diagonal: Option<Diagonal>,
}

impl Borders {
    /// The same border on all four sides, without diagonal lines.
    pub fn all(style: BorderStyle, color: Option<Color>) -> Self {
        let border = Some(Border::new(style, color));
        Self {
            top: border,
            right: border,
            bottom: border,
            left: border,
            diagonal: None,
        }
    }
}

/// The diagonal lines of [`Borders`]: one line style and colour for both
/// directions, as in Excel.
///
/// # Examples
///
/// ```
/// use cellstream::{Border, BorderStyle, Borders, Diagonal, DiagonalDirection};
///
/// let mut crossed = Borders::default();
/// let thin = Border::new(BorderStyle::Thin, None);
/// crossed.diagonal = Some(Diagonal::new(DiagonalDirection::Both, thin));
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Diagonal {
    /// Which lines there are.
    pub direction: DiagonalDirection,
    /// Their line style and colour.
    pub border: Border,
}

impl Diagonal {
    /// Diagonal lines in this direction, with the style and colour of
    /// `border`.
    pub fn new(direction: DiagonalDirection, border: Border) -> Self {
        Self { direction, border }
    }

    /// The lines of a file that says of each direction whether it is there;
    /// none without either.
    pub(crate) fn of(up: bool, down: bool, border: Border) -> Option<Self> {
        let direction = match (up, down) {
            (true, true) => DiagonalDirection::Both,
            (true, false) => DiagonalDirection::Up,
            (false, true) => DiagonalDirection::Down,
            (false, false) => return None,
        };
        Some(Self { direction, border })
    }
}

/// The direction of a [`Diagonal`], from left to right.
///
/// # Examples
///
/// ```
/// use cellstream::{Border, BorderStyle, Diagonal, DiagonalDirection};
///
/// let up = Diagonal::new(DiagonalDirection::Up, Border::new(BorderStyle::Hair, None));
/// assert_eq!(up.direction, DiagonalDirection::Up);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiagonalDirection {
    /// From the bottom left corner to the top right one.
    Up,
    /// From the top left corner to the bottom right one.
    Down,
    /// Both lines.
    Both,
}

impl DiagonalDirection {
    /// Whether the line up is there.
    pub(crate) fn has_up(self) -> bool {
        self != Self::Down
    }

    /// Whether the line down is there.
    pub(crate) fn has_down(self) -> bool {
        self != Self::Up
    }
}

/// One side of [`Borders`]: a line style and an optional colour.
///
/// # Examples
///
/// ```
/// use cellstream::{Border, BorderStyle, Color};
///
/// let border = Border::new(BorderStyle::Medium, Some(Color::rgb(0, 0, 0)));
/// assert_eq!(border.style, BorderStyle::Medium);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Border {
    /// The line style.
    pub style: BorderStyle,
    /// The colour; `None` means the default of the File Format.
    pub color: Option<Color>,
}

impl Border {
    /// A border with this line style and colour.
    pub fn new(style: BorderStyle, color: Option<Color>) -> Self {
        Self { style, color }
    }
}

/// An RGB colour, written `#RRGGBB`, without alpha.
///
/// # Examples
///
/// ```
/// use cellstream::Color;
///
/// let orange = Color::rgb(0xFF, 0xA5, 0x00);
/// assert_eq!(orange.to_string(), "#FFA500");
/// assert_eq!((orange.r(), orange.g(), orange.b()), (255, 165, 0));
/// assert_eq!("#ffa500".parse::<Color>().ok(), Some(orange));
/// assert_eq!("F00".parse::<Color>().ok(), Some(Color::rgb(0xFF, 0, 0)));
/// assert_eq!("0a5".parse::<Color>().ok(), Some(Color::rgb(0, 0xAA, 0x55)));
/// for text in ["", "#", "FFA50", "#FFA5000", "GGG", "##F00", " F00", "+F00", "F٠0"] {
///     let error = text.parse::<Color>().unwrap_err();
///     assert_eq!(error.kind(), cellstream::ErrorKind::InvalidValue, "{text}");
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    r: u8,
    g: u8,
    b: u8,
}

impl Color {
    /// The colour with these red, green and blue components.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// The red component.
    pub fn r(self) -> u8 {
        self.r
    }

    /// The green component.
    pub fn g(self) -> u8 {
        self.g
    }

    /// The blue component.
    pub fn b(self) -> u8 {
        self.b
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }
}

/// 3 or 6 hex digits, in any case, after an optional `#`; `#F00` is
/// `#FF0000` (spec §7.1).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for any other text.
impl std::str::FromStr for Color {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let digits = text.strip_prefix('#').unwrap_or(text);
        let [_, r, g, b] = match (digits.len(), crate::hex::parse(digits)) {
            (6, Some(rgb)) => rgb.to_be_bytes(),
            // 0xRGB spread to 0x0R0G0B, then each digit doubled.
            (3, Some(rgb)) => {
                (((rgb & 0xF00) << 8 | (rgb & 0xF0) << 4 | rgb & 0xF) * 0x11).to_be_bytes()
            }
            _ => {
                return Err(Error::new(
                    ErrorKind::InvalidValue,
                    format!("the colour \"{text}\" is not 3 or 6 hex digits"),
                ));
            }
        };
        Ok(Self::rgb(r, g, b))
    }
}

/// The underline of a [`Font`].
///
/// # Examples
///
/// ```
/// use cellstream::{Font, Underline};
///
/// let mut font = Font::default();
/// font.underline = Some(Underline::Single);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Underline {
    /// No line: in the Font of a [`TextRun`](crate::TextRun) it takes away
    /// the underline of the Cell; in that of a [`Style`] it is as `None`.
    None,
    /// One line.
    Single,
    /// Two lines.
    Double,
    /// One line, the accounting kind of spreadsheets: under the width of
    /// the Cell rather than of its text.
    SingleAccounting,
    /// Two lines, the accounting kind.
    DoubleAccounting,
}

/// The position of the text of a [`Font`] above or below its line, in
/// smaller characters.
///
/// # Examples
///
/// ```
/// use cellstream::{Font, Script};
///
/// let mut font = Font::default();
/// font.script = Some(Script::Superscript);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Script {
    /// On the line: in the Font of a [`TextRun`](crate::TextRun) it takes
    /// away the script of the Cell; in that of a [`Style`] it is as `None`.
    Baseline,
    /// Above the line, as the 2 of m².
    Superscript,
    /// Below the line, as the 2 of H₂O.
    Subscript,
}

/// The line style of a [`Border`]: the 13 styles of Excel.
///
/// # Examples
///
/// ```
/// use cellstream::{BorderStyle, Borders};
///
/// let dashed = Borders::all(BorderStyle::Dashed, None);
/// assert_eq!(dashed.left.map(|border| border.style), Some(BorderStyle::Dashed));
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BorderStyle {
    /// Thin line.
    Thin,
    /// Medium line.
    Medium,
    /// Dashed line.
    Dashed,
    /// Dotted line.
    Dotted,
    /// Thick line.
    Thick,
    /// Double line.
    Double,
    /// Hairline.
    Hair,
    /// Medium dashed line.
    MediumDashed,
    /// Dash dot line.
    DashDot,
    /// Medium dash dot line.
    MediumDashDot,
    /// Dash dot dot line.
    DashDotDot,
    /// Medium dash dot dot line.
    MediumDashDotDot,
    /// Slanted dash dot line.
    SlantDashDot,
}

/// The horizontal alignment of a [`Style`]: the 8 values of Excel.
///
/// # Examples
///
/// ```
/// use cellstream::{HAlign, Style};
///
/// let mut style = Style::default();
/// style.h_align = Some(HAlign::Right);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HAlign {
    /// Text to the left, numbers to the right.
    General,
    /// Left.
    Left,
    /// Centred.
    Center,
    /// Right.
    Right,
    /// Repeats the content to fill the Cell.
    Fill,
    /// Justified.
    Justify,
    /// Centred across the selection.
    CenterContinuous,
    /// Distributed.
    Distributed,
}

/// The vertical alignment of a [`Style`]: the 5 values of Excel.
///
/// # Examples
///
/// ```
/// use cellstream::{Style, VAlign};
///
/// let mut style = Style::default();
/// style.v_align = Some(VAlign::Top);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VAlign {
    /// Top.
    Top,
    /// Centred.
    Center,
    /// Bottom.
    Bottom,
    /// Justified.
    Justify,
    /// Distributed.
    Distributed,
}

/// An opaque handle to a Style.
///
/// When reading, it is the entry of the Style in the file, without
/// deduplication. When writing, it comes from registering a Style. It holds
/// only for the Reader or the Writer that gave it: any other refuses it with
/// [`ErrorKind::Usage`], except the Writer of a csv, which discards Styles.
/// The `StyleId`s of two Readers are never equal, even on the same file.
///
/// # Examples
///
/// ```
/// use cellstream::{CellInput, StyleId};
///
/// fn styled(value: f64, style: StyleId) -> CellInput<'static> {
///     CellInput::new(value).with_style(style)
/// }
/// # let _ = styled;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StyleId {
    index: u32,
    /// [`Owner::NONE`] inside a Reader or a Writer; the one that gave it
    /// once outside.
    owner: Owner,
}

impl StyleId {
    /// The default Style of a Writer.
    pub(crate) const DEFAULT: Self = Self {
        index: 0,
        owner: Owner::NONE,
    };

    /// The position of the Style in the registry or in the file.
    pub(crate) fn index(self) -> Option<usize> {
        usize::try_from(self.index).ok()
    }

    /// The Style at `index` among the Styles of a file being read.
    pub(crate) fn from_index(index: u32) -> Self {
        Self {
            index,
            owner: Owner::NONE,
        }
    }

    /// The same Style, as `owner` gives it outside.
    pub(crate) fn owned_by(self, owner: Owner) -> Self {
        Self { owner, ..self }
    }

    /// Whether `owner` gave it.
    pub(crate) fn is_of(self, owner: Owner) -> bool {
        self.owner == owner
    }

    /// A `StyleId` out of thin air, for the tests of the File Formats.
    #[cfg(test)]
    pub(crate) fn from_test(index: u32) -> Self {
        Self::from_index(index)
    }
}

/// The identity of the Reader or the Writer that gave a [`StyleId`]. Not
/// zero, so that an `Option<StyleId>` is as small as a `StyleId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Owner(NonZeroU32);

impl Owner {
    /// Of no Reader and no Writer.
    const NONE: Self = Self(NonZeroU32::MIN);
}

impl Default for Owner {
    /// An identity never given before in the process.
    // shortcut: it repeats after 4 billion Readers and Writers, a u64 when
    // a process opens that many.
    fn default() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(2);
        NonZeroU32::new(NEXT.fetch_add(1, Ordering::Relaxed)).map_or(Self::NONE, Self)
    }
}

/// The deduplicated Styles of a Writer, in registration order.
///
/// Entry 0 is always the default Style. The Styles stay in RAM, counted in
/// the Memory Budget.
#[derive(Debug)]
pub(crate) struct StyleRegistry {
    styles: Vec<Style>,
    ids: HashMap<Key, StyleId>,
    owner: Owner,
}

/// Fixed estimate of the overhead of one entry: the slot of the map and the
/// allocator headers of its strings.
const ENTRY_OVERHEAD: usize = 64;

impl StyleRegistry {
    /// A registry holding only the default Style, as [`StyleId`] 0.
    pub(crate) fn new(budget: &mut MemoryBudget) -> Result<Self> {
        let mut registry = Self {
            styles: Vec::new(),
            ids: HashMap::new(),
            owner: Owner::default(),
        };
        registry.add(Style::default(), budget)?;
        Ok(registry)
    }

    /// The id of `style`, registering it if it is new.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] if the rotation is outside -90..=90, if the
    /// text is both vertical and rotated, if the indent is above 250, or if
    /// the font size is not finite and greater than 0;
    /// [`ErrorKind::MemoryBudgetExceeded`] if a new Style does not fit.
    pub(crate) fn add(&mut self, style: Style, budget: &mut MemoryBudget) -> Result<StyleId> {
        validate(&style)?;
        let key = Key(style);
        if let Some(&id) = self.ids.get(&key) {
            return Ok(id);
        }
        let id = u32::try_from(self.styles.len())
            .map(|index| StyleId::from_index(index).owned_by(self.owner))
            .map_err(|_| Error::new(ErrorKind::LimitExceeded, "too many Styles"))?;
        budget.reserve(estimate(&key.0))?;
        self.styles.push(key.0.clone());
        self.ids.insert(key, id);
        Ok(id)
    }

    /// The id of `style` if it is already registered, after validating it as
    /// [`add`](Self::add) does. A File Format checks its own limits on a new
    /// Style before registering it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] as [`add`](Self::add).
    pub(crate) fn find(&self, style: &Style) -> Result<Option<StyleId>> {
        validate(style)?;
        Ok(self.ids.get(&Key(style.clone())).copied())
    }

    /// `id` as the tables of the Writer know it, without its owner.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`], at `at`, if this registry did not give it.
    pub(crate) fn own(&self, id: Option<StyleId>, at: &Location) -> Result<Option<StyleId>> {
        match id {
            Some(id) if !id.is_of(self.owner) => {
                Err(Error::unknown_style().with_location(at.clone()))
            }
            id => Ok(id.map(|id| id.owned_by(Owner::NONE))),
        }
    }

    /// The Style at the position of `id`, or `None` past the last one.
    pub(crate) fn get(&self, id: StyleId) -> Option<&Style> {
        id.index().and_then(|index| self.styles.get(index))
    }
}

/// Checks what no File Format accepts in `style`.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] as [`StyleRegistry::add`].
pub(crate) fn validate(style: &Style) -> Result<()> {
    if let Some(rotation) = style.rotation
        && !(-90..=90).contains(&rotation)
    {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!("rotation {rotation} is outside -90..=90 degrees"),
        ));
    }
    if style.vertical_text == Some(true) && style.rotation.is_some_and(|r| r != 0) {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            "vertical text cannot also be rotated: xls and xlsx store both in one field",
        ));
    }
    if let Some(indent) = style.indent
        && indent > MAX_INDENT
    {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!("indent {indent} is above {MAX_INDENT} levels"),
        ));
    }
    validate_font(&style.font)
}

/// Checks what no File Format accepts in `font`, of a Style or of a run.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for a size that is not finite and greater
/// than 0.
pub(crate) fn validate_font(font: &Font) -> Result<()> {
    if let Some(size) = font.size
        && !(size.is_finite() && size > 0.0)
    {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!("font size {size} is not a finite number of points greater than 0"),
        ));
    }
    Ok(())
}

/// Conservative estimate of the memory of one entry: the Style is stored
/// twice (in the list and as a key), each with its strings.
fn estimate(style: &Style) -> usize {
    let strings = style.font.name.as_ref().map_or(0, String::capacity)
        + style.number_format.as_ref().map_or(0, String::capacity);
    2 * (size_of::<Style>() + strings) + size_of::<StyleId>() + ENTRY_OVERHEAD
}

/// A validated Style as a map key: the font size is finite, so comparing its
/// bits is a total equality.
#[derive(Debug, PartialEq)]
struct Key(Style);

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let Style {
            font,
            fill,
            borders,
            h_align,
            v_align,
            wrap_text,
            shrink_to_fit,
            rotation,
            vertical_text,
            locked,
            hidden,
            number_format,
            indent,
        } = &self.0;
        let Font {
            name,
            size,
            bold,
            italic,
            underline,
            strikethrough,
            color,
            script,
        } = font;
        name.hash(state);
        size.map(f64::to_bits).hash(state);
        (bold, italic, underline, strikethrough, color, script).hash(state);
        (fill, borders, h_align, v_align, wrap_text, shrink_to_fit).hash(state);
        (rotation, vertical_text, locked, hidden, number_format).hash(state);
        indent.hash(state);
    }
}

/// `default` with the neutral value of each property it does not say, so
/// an explicit neutral value is absent after [`difference`] (spec §5.3,
/// Phase 9 grilling Q12): false flags, `General`, rotation and indent 0,
/// locked, and the vertical alignment `v_align` (`Bottom` in xlsx and xls,
/// none in ods).
/// No underline and no script are already `None`.
pub(crate) fn with_neutrals(mut default: Style, v_align: Option<VAlign>) -> Style {
    for flag in [
        &mut default.font.bold,
        &mut default.font.italic,
        &mut default.font.strikethrough,
        &mut default.wrap_text,
        &mut default.shrink_to_fit,
        &mut default.vertical_text,
        &mut default.hidden,
    ] {
        flag.get_or_insert(false);
    }
    default.locked.get_or_insert(true);
    default.h_align.get_or_insert(HAlign::General);
    default.rotation.get_or_insert(0);
    default.indent.get_or_insert(0);
    default.v_align = default.v_align.or(v_align);
    default
}

/// `full` without what equals `default`: a Style read from a file holds
/// only what differs from the default of its Workbook (spec §5.3).
pub(crate) fn difference(full: Style, default: &Style) -> Style {
    let mut style = Style {
        font: font_difference(full.font, &default.font),
        ..Style::default()
    };
    style.fill = pick(full.fill, default.fill.as_ref());
    style.borders.top = pick(full.borders.top, default.borders.top.as_ref());
    style.borders.right = pick(full.borders.right, default.borders.right.as_ref());
    style.borders.bottom = pick(full.borders.bottom, default.borders.bottom.as_ref());
    style.borders.left = pick(full.borders.left, default.borders.left.as_ref());
    style.borders.diagonal = pick(full.borders.diagonal, default.borders.diagonal.as_ref());
    style.h_align = pick(full.h_align, default.h_align.as_ref());
    style.v_align = pick(full.v_align, default.v_align.as_ref());
    style.wrap_text = pick(full.wrap_text, default.wrap_text.as_ref());
    style.shrink_to_fit = pick(full.shrink_to_fit, default.shrink_to_fit.as_ref());
    style.rotation = pick(full.rotation, default.rotation.as_ref());
    style.vertical_text = pick(full.vertical_text, default.vertical_text.as_ref());
    style.locked = pick(full.locked, default.locked.as_ref());
    style.hidden = pick(full.hidden, default.hidden.as_ref());
    style.number_format = pick(full.number_format, default.number_format.as_ref());
    style.indent = pick(full.indent, default.indent.as_ref());
    style
}

/// `full` without what equals `default`.
fn font_difference(full: Font, default: &Font) -> Font {
    Font {
        name: pick(full.name, default.name.as_ref()),
        size: pick(full.size, default.size.as_ref()),
        bold: pick(full.bold, default.bold.as_ref()),
        italic: pick(full.italic, default.italic.as_ref()),
        underline: pick(full.underline, default.underline.as_ref()),
        strikethrough: pick(full.strikethrough, default.strikethrough.as_ref()),
        color: pick(full.color, default.color.as_ref()),
        script: pick(full.script, default.script.as_ref()),
    }
}

/// `value`, unless it is that of the `default`.
fn pick<T: PartialEq>(value: Option<T>, default: Option<&T>) -> Option<T> {
    if value.as_ref() == default {
        None
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::budget;

    fn bold() -> Style {
        let mut style = Style::default();
        style.font.bold = Some(true);
        style
    }

    #[test]
    fn default_style_is_id_zero() {
        let mut budget = budget();
        let mut registry = StyleRegistry::new(&mut budget).unwrap();
        let id = registry.add(Style::default(), &mut budget).unwrap();
        assert_eq!(id.index(), Some(0));
        assert_eq!(registry.get(id), Some(&Style::default()));
    }

    #[test]
    fn equal_styles_share_one_id() {
        let mut budget = budget();
        let mut registry = StyleRegistry::new(&mut budget).unwrap();
        let first = registry.add(bold(), &mut budget).unwrap();
        let used = budget.used();
        let second = registry.add(bold(), &mut budget).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.index(), Some(1));
        assert_eq!(budget.used(), used);
        assert_eq!(registry.get(StyleId::from_test(2)), None);
    }

    #[test]
    fn different_styles_get_new_ids_in_order() {
        let mut budget = budget();
        let mut registry = StyleRegistry::new(&mut budget).unwrap();
        let mut italic = Style::default();
        italic.font.italic = Some(true);
        let first = registry.add(bold(), &mut budget).unwrap();
        let second = registry.add(italic.clone(), &mut budget).unwrap();
        assert_eq!([first, second].map(StyleId::index), [Some(1), Some(2)]);
        assert_eq!(registry.get(second), Some(&italic));
        assert_eq!(registry.get(StyleId::from_test(3)), None);
    }

    #[test]
    fn equal_font_sizes_share_one_id() {
        let mut budget = budget();
        let mut registry = StyleRegistry::new(&mut budget).unwrap();
        let mut a = Style::default();
        a.font.size = Some(11.0);
        let b = a.clone();
        assert_eq!(
            registry.add(a, &mut budget).unwrap(),
            registry.add(b, &mut budget).unwrap()
        );
    }

    // Spec §5.3: xls and xlsx have one field for rotation and vertical text.
    #[test]
    fn vertical_text_with_rotation_is_invalid() {
        let mut budget = budget();
        let mut registry = StyleRegistry::new(&mut budget).unwrap();
        let both = Style {
            rotation: Some(45),
            vertical_text: Some(true),
            ..Style::default()
        };
        let error = registry.add(both, &mut budget).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        for (rotation, vertical_text) in [
            (Some(0), Some(true)),
            (Some(45), Some(false)),
            (None, Some(true)),
        ] {
            let style = Style {
                rotation,
                vertical_text,
                ..Style::default()
            };
            assert!(registry.add(style, &mut budget).is_ok());
        }
    }

    // Spec §5.3 (user decision, #523 8.18 R19): one decoding for `trot` of
    // xls and `textRotation` of xlsx; vertical text has no rotation.
    #[test]
    fn the_rotation_field_of_xls_and_xlsx() {
        for (field, expected) in [
            (0, (Some(0), Some(false))),
            (90, (Some(90), Some(false))),
            (91, (Some(-1), Some(false))),
            (180, (Some(-90), Some(false))),
            (255, (None, Some(true))),
            (181, (None, None)),
            (254, (None, None)),
            (256, (None, None)),
            (u32::MAX, (None, None)),
        ] {
            assert_eq!(rotation_field(field), expected, "{field}");
        }
    }

    #[test]
    fn rotation_outside_range_is_invalid() {
        let mut budget = budget();
        let mut registry = StyleRegistry::new(&mut budget).unwrap();
        for rotation in [-91, 91] {
            let style = Style {
                rotation: Some(rotation),
                ..Style::default()
            };
            let error = registry.add(style, &mut budget).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue);
        }
        let edge = Style {
            rotation: Some(-90),
            ..Style::default()
        };
        assert!(registry.add(edge, &mut budget).is_ok());
    }

    // Spec §5.3 (user decision, #827 11.3b): 0 to 250 in every File Format.
    #[test]
    fn indent_above_250_is_invalid() {
        let mut budget = budget();
        let mut registry = StyleRegistry::new(&mut budget).unwrap();
        let mut indented = |indent| {
            let style = Style {
                indent: Some(indent),
                ..Style::default()
            };
            registry.add(style, &mut budget).map_err(|e| e.kind())
        };
        assert!(indented(250).is_ok());
        assert_eq!(indented(251), Err(ErrorKind::InvalidValue));
    }

    #[test]
    fn font_size_must_be_finite_and_positive() {
        let mut budget = budget();
        let mut registry = StyleRegistry::new(&mut budget).unwrap();
        for size in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let mut style = Style::default();
            style.font.size = Some(size);
            let error = registry.add(style, &mut budget).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue);
        }
        assert_eq!(registry.get(StyleId::from_test(1)), None);
    }

    #[test]
    fn styles_count_in_the_budget() {
        let mut budget = budget();
        let mut registry = StyleRegistry::new(&mut budget).unwrap();
        let mut added = 0;
        let error = loop {
            let style = Style {
                number_format: Some(format!("0.{added:0>2000}")),
                ..Style::default()
            };
            match registry.add(style, &mut budget) {
                Ok(_) => added += 1,
                Err(error) => break error,
            }
        };
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert!(added > 0);
        assert!(budget.used() <= crate::MIN_MEMORY_BUDGET);
    }
}
