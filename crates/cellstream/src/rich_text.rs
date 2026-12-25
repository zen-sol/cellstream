//! Rich Text: a String made of runs, each with its own Font (spec §5.1).

use crate::{Font, Value};

/// A String made of runs, each with its own [`Font`].
///
/// To write one, give it as the [`Value`] of a Cell. As the Cached Result of
/// a Formula, and in a csv, only its [`text`](Self::text) is written. A
/// Reader gives the Value of such a Cell as a [`Value::String`], and its runs
/// with [`CellRef::rich_text`](crate::CellRef::rich_text).
///
/// # Examples
///
/// ```
/// use cellstream::{CellInput, Font, RichText, TextRun, Value};
///
/// let mut bold = Font::default();
/// bold.bold = Some(true);
/// let total = RichText::new([
///     TextRun::new("Total "),
///     TextRun::new("due").with_font(bold),
/// ]);
/// assert_eq!(total.text(), "Total due");
/// assert_eq!(total.runs().len(), 2);
/// let cell = CellInput::new(&total);
/// assert_eq!(cell.value, Value::RichText(&total));
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct RichText {
    /// The text of the runs, one after the other.
    text: String,
    runs: Vec<TextRun>,
}

impl RichText {
    /// The Rich Text of these runs, in order.
    pub fn new(runs: impl IntoIterator<Item = TextRun>) -> Self {
        let runs: Vec<_> = runs.into_iter().collect();
        Self {
            text: runs.iter().map(|run| run.text.as_str()).collect(),
            runs,
        }
    }

    /// The whole text, without the Fonts.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The runs, in order.
    pub fn runs(&self) -> &[TextRun] {
        &self.runs
    }
}

impl<'a> From<&'a RichText> for Value<'a> {
    fn from(value: &'a RichText) -> Self {
        Self::RichText(value)
    }
}

/// A run of a [`RichText`]: a piece of its text and the Font it has.
///
/// # Examples
///
/// ```
/// use cellstream::{Color, Font, TextRun};
///
/// let mut red = Font::default();
/// red.color = Some(Color::rgb(0xC0, 0, 0));
/// let run = TextRun::new("overdue").with_font(red);
/// assert_eq!(run.text, "overdue");
/// assert_eq!(TextRun::new("plain").font, None);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct TextRun {
    /// The text of the run.
    pub text: String,
    /// The Font of the run: an attribute that is `None` is that of the Font
    /// of the Cell. Without a Font the run has the one of the Cell.
    pub font: Option<Font>,
}

impl TextRun {
    /// A run with this text and the Font of the Cell.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            font: None,
        }
    }

    /// Sets the Font.
    #[must_use]
    pub fn with_font(mut self, font: Font) -> Self {
        self.font = Some(font);
        self
    }
}
