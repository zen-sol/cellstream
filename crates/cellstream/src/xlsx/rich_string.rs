//! The string of an `<si>` of the Shared Strings Table or of the `<is>` of a
//! Cell while it is read ([ECMA-376-1] §18.4.8 si, §18.3.1.53 is: both are
//! a `CT_Rst`): its text and the runs of its Rich Text (spec §5.1, §9.1).

use std::borrow::Cow;

use super::package::MAIN_NS;
use super::stylesheet::{FontSpec, RunFonts};
use super::xstring::decode_xstring_counted;
use crate::Result;
use crate::memory::{Charge, MemoryBudget};
use crate::rich_text::PackedRuns;
use crate::xml_reader::Element;

/// A string being read, reused from one to the next; its buffers count in
/// the Memory Budget.
#[derive(Debug, Default)]
pub(super) struct RichString {
    text: String,
    text_charge: Charge,
    runs: PackedRuns,
    /// The bytes of `text` that `runs` cover.
    covered: usize,
    /// Whether a run has a Font: without one the string has no runs.
    has_font: bool,
    /// Where the `<t>` being read starts in `text`.
    t: Option<usize>,
    /// The `<r>` being read.
    run: Option<Run>,
    /// Inside `<rPh>`.
    in_phonetic: bool,
    /// The names of the Font of the `<r>` being read.
    name_charge: Charge,
}

/// An `<r>` ([ECMA-376-1] §18.4.4).
#[derive(Debug, Default)]
struct Run {
    /// Where its text starts.
    start: usize,
    /// The Font of `<rPr>`, if it says something.
    font: Option<FontSpec>,
    /// Inside `<rPr>`.
    in_font: bool,
}

impl RichString {
    /// Starts a new string, keeping the capacity.
    pub(super) fn clear(&mut self) {
        self.text.clear();
        self.runs.clear();
        self.covered = 0;
        self.has_font = false;
        self.t = None;
        self.run = None;
        self.in_phonetic = false;
    }

    /// Gives back what the string holds in `budget`.
    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.text_charge.clear(budget);
        self.text = String::new();
        self.runs.release(budget);
        self.name_charge.clear(budget);
    }

    /// The text read so far.
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// The runs, a text of [`PackedRuns`]: empty if none has a Font.
    pub(super) fn runs(&self) -> &str {
        if self.has_font {
            self.runs.as_str()
        } else {
            ""
        }
    }

    /// Appends `piece` to the text.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
    /// if it does not fit.
    pub(super) fn push(&mut self, piece: &str, budget: &mut MemoryBudget) -> Result<()> {
        self.text_charge.push_str(&mut self.text, piece, budget)
    }

    /// Appends `piece` if it is in a `<t>` that counts, as [`push`](Self::push).
    pub(super) fn push_t(&mut self, piece: &str, budget: &mut MemoryBudget) -> Result<()> {
        if self.t.is_some() {
            self.push(piece, budget)?;
        }
        Ok(())
    }

    /// Reads the start of `element`, `depth` levels inside the `<si>` or the
    /// `<is>`, from 1.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
    /// if the name of a Font does not fit.
    pub(super) fn start(
        &mut self,
        depth: usize,
        element: &Element<'_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let is = |name| element.is(MAIN_NS, name);
        match (depth, &mut self.run) {
            // §18.4.6 rPh is a phonetic guide, not part of the text.
            (1, _) if is("rPh") => self.in_phonetic = true,
            (1 | 2, _) if is("t") && !self.in_phonetic => self.t = Some(self.text.len()),
            (1, run) if is("r") => {
                *run = Some(Run {
                    start: self.text.len(),
                    ..Run::default()
                });
            }
            (2, Some(run)) => run.in_font = is("rPr"),
            (3, Some(run)) if run.in_font => {
                let font = run.font.get_or_insert_default();
                // The text is there all the same: an attribute that cannot be
                // read is as not said, unlike in `styles.xml`.
                let _ = font.read_child(element, "");
                if is("rFont") {
                    self.name_charge.add(budget, font.name_len())?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Reads the end of the element `depth` levels inside.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
    /// if the runs do not fit.
    pub(super) fn end(
        &mut self,
        depth: usize,
        fonts: &RunFonts,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if depth > 2 {
            return Ok(());
        }
        if let Some(start) = self.t.take() {
            self.decode(start, budget)?;
        }
        match (depth, &mut self.run) {
            (2, Some(run)) => run.in_font = false,
            (1, run) => {
                self.in_phonetic = false;
                if let Some(run) = run.take() {
                    self.end_run(&run, fonts, budget)?;
                    self.name_charge.clear(budget);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Decodes the `ST_Xstring` of the `<t>` that starts at `start`: each on
    /// its own, as Excel does.
    fn decode(&mut self, start: usize, budget: &mut MemoryBudget) -> Result<()> {
        let mut copy = Charge::default();
        let raw = self.text.get(start..).unwrap_or_default();
        if let Cow::Owned(decoded) = decode_xstring_counted(raw, &mut copy, budget)? {
            // Never longer than what it decodes.
            self.text.truncate(start);
            self.text.push_str(&decoded);
        }
        copy.clear(budget);
        Ok(())
    }

    /// Adds `run`, whose text is read. As in Excel, a run without a Font has
    /// that of the Cell before the first run with one, and the Normal font
    /// after it; one without text is not there.
    fn end_run(&mut self, run: &Run, fonts: &RunFonts, budget: &mut MemoryBudget) -> Result<()> {
        let len = self.text.len() - run.start;
        if len == 0 {
            return Ok(());
        }
        self.cover(run.start, budget)?;
        self.covered = self.text.len();
        match &run.font {
            Some(font) => {
                self.has_font = true;
                self.runs.push(len, Some(&fonts.of(font)), budget)
            }
            None if self.has_font => self.runs.push(len, Some(&fonts.normal), budget),
            None => self.runs.push(len, None, budget),
        }
    }

    /// Covers the text up to `end`, out of any `<r>`, with a run without a
    /// Font.
    fn cover(&mut self, end: usize, budget: &mut MemoryBudget) -> Result<()> {
        if end > self.covered {
            self.runs.push(end - self.covered, None, budget)?;
            self.covered = end;
        }
        Ok(())
    }

    /// Ends the string.
    ///
    /// # Errors
    ///
    /// As [`end`](Self::end).
    pub(super) fn finish(&mut self, budget: &mut MemoryBudget) -> Result<()> {
        if self.has_font {
            self.cover(self.text.len(), budget)?;
        }
        Ok(())
    }
}
