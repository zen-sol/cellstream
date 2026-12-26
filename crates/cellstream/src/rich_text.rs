//! Rich Text: a String made of runs, each with its own Font (spec §5.1).

use crate::memory::{Charge, MemoryBudget};
use crate::{Color, Font, Result, Script, Underline, Value};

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

/// The underlines and the scripts in the order of their digit in
/// [`PackedRuns`].
const UNDERLINES: [Option<Underline>; 5] = [
    None,
    Some(Underline::Single),
    Some(Underline::Double),
    Some(Underline::SingleAccounting),
    Some(Underline::DoubleAccounting),
];
const SCRIPTS: [Option<Script>; 3] = [None, Some(Script::Superscript), Some(Script::Subscript)];

/// The runs of a String of a file as one text, which the string store of the
/// Readers keeps, and spills, with the String: a Font has a name of any
/// length, and a file any number of Fonts.
///
/// Of each run the bytes of its text, then `-` if it has the Font of its
/// Cell, or its whole Font: the digits of bold, italic, strikethrough,
/// underline and script, the bits of the size, the colour, the bytes of the
/// name and the name; `-` for a size, a colour or a name that is not there.
/// Each field ends with a space.
#[derive(Debug, Default)]
pub(crate) struct PackedRuns {
    text: String,
    charge: Charge,
}

impl PackedRuns {
    /// Empties the runs, keeping the capacity.
    pub(crate) fn clear(&mut self) {
        self.text.clear();
    }

    /// Gives back what the runs hold in `budget`.
    pub(crate) fn release(&mut self, budget: &mut MemoryBudget) {
        self.charge.clear(budget);
        self.text = String::new();
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.text
    }

    /// Appends a run of `len` bytes with `font`, the whole Font of the run in
    /// the file, or with that of the Cell.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
    /// if it does not fit.
    pub(crate) fn push(
        &mut self,
        len: usize,
        font: Option<&Font>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let fields = match font {
            None => format!("{len} - "),
            Some(font) => {
                let flag = |flag| u8::from(flag == Some(true));
                let digit = |at: Option<usize>| at.unwrap_or(0);
                let or_none = |field: Option<String>| field.unwrap_or_else(|| "-".to_owned());
                format!(
                    "{len} {}{}{}{}{} {} {} {} ",
                    flag(font.bold),
                    flag(font.italic),
                    flag(font.strikethrough),
                    digit(UNDERLINES.iter().position(|&line| line == font.underline)),
                    digit(SCRIPTS.iter().position(|&script| script == font.script)),
                    or_none(font.size.map(|size| size.to_bits().to_string())),
                    or_none(font.color.map(|color| color.to_string())),
                    or_none(font.name.as_ref().map(|name| name.len().to_string())),
                )
            }
        };
        let name = font.and_then(|font| font.name.as_deref()).unwrap_or("");
        self.charge.push_str(&mut self.text, &fields, budget)?;
        self.charge.push_str(&mut self.text, name, budget)
    }
}

/// The runs of `packed`, a text of [`PackedRuns`]: the bytes of the text of
/// each and its whole Font, or none for that of the Cell.
pub(crate) fn unpack_runs(
    mut packed: &str,
) -> impl Iterator<Item = (usize, Option<Font>)> + Clone + '_ {
    std::iter::from_fn(move || {
        let mut field = || {
            let (field, rest) = packed.split_once(' ')?;
            packed = rest;
            Some(field)
        };
        let len = field()?.parse().ok()?;
        let digits = field()?;
        if digits == "-" {
            return Some((len, None));
        }
        let digit = |at| usize::from(digits.as_bytes().get(at).map_or(0, |digit| digit - b'0'));
        let mut font = Font {
            name: None,
            bold: Some(digit(0) == 1),
            italic: Some(digit(1) == 1),
            strikethrough: Some(digit(2) == 1),
            underline: UNDERLINES.get(digit(3)).copied().flatten(),
            script: SCRIPTS.get(digit(4)).copied().flatten(),
            size: field()?.parse().ok().map(f64::from_bits),
            color: field()?.parse::<Color>().ok(),
        };
        if let Ok(len) = field()?.parse::<usize>() {
            let (name, rest) = packed.split_at_checked(len)?;
            packed = rest;
            font.name = Some(name.to_owned());
        }
        Some((len, Some(font)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::budget;

    // Spec §5.1: what a file says of each run comes back from the store.
    #[test]
    fn packed_runs_come_back() {
        let whole = |change: &dyn Fn(&mut Font)| {
            let mut font = Font {
                bold: Some(false),
                italic: Some(false),
                strikethrough: Some(false),
                ..Font::default()
            };
            change(&mut font);
            Some(font)
        };
        let mut runs = vec![
            (3, None),
            (0, whole(&|_| {})),
            (7, whole(&|font| font.bold = Some(true))),
            (7, whole(&|font| font.italic = Some(true))),
            (7, whole(&|font| font.strikethrough = Some(true))),
            (7, whole(&|font| font.size = Some(10.3))),
            (7, whole(&|font| font.color = Some(Color::rgb(1, 0xAB, 0)))),
            (7, whole(&|font| font.name = Some(String::new()))),
            (12, whole(&|font| font.name = Some("Ünï - 3 ".into()))),
        ];
        for underline in UNDERLINES {
            runs.push((1, whole(&|font| font.underline = underline)));
        }
        for script in SCRIPTS {
            runs.push((2, whole(&|font| font.script = script)));
        }
        let mut budget = budget();
        let mut packed = PackedRuns::default();
        for (len, font) in &runs {
            packed.push(*len, font.as_ref(), &mut budget).unwrap();
        }
        assert_eq!(unpack_runs(packed.as_str()).collect::<Vec<_>>(), runs);
        assert!(budget.used() >= packed.as_str().len());
        packed.release(&mut budget);
        assert_eq!(budget.used(), 0);
        assert_eq!(unpack_runs("").count(), 0);
    }
}
