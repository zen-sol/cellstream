//! The runs of the Rich Texts of an ods: each a `text:span` with an automatic
//! style of the family `text` (ODF 1.4 Part 3 §6.1.7, §16.2; spec §9.3).

use std::collections::HashMap;
use std::fmt::Write as _;

use super::writer::{check_font_name, push_line};
use crate::memory::{Charge, MemoryBudget};
use crate::style::ods::run_properties;
use crate::style::validate_font;
use crate::{Font, Result, RichText, StyleFidelity};

/// How many [`TextStyles`] held at [`TextStyles::mark`].
pub(super) struct Mark {
    ids: usize,
    /// Bytes of the XML.
    xml: usize,
    fonts: usize,
}

/// The automatic text styles of a Workbook, named `prefix` and a number from
/// 1.
pub(super) struct TextStyles {
    prefix: String,
    /// The Normal font, the one of a Cell of the default Style.
    normal: Font,
    fidelity: StyleFidelity,
    /// The number of each style, by its properties.
    ids: HashMap<String, usize>,
    /// The table of `ids` and its keys.
    ids_charge: Charge,
    /// The `style:style` elements.
    xml: String,
    xml_charge: Charge,
    /// The fonts they name, each once, in order.
    fonts: Vec<String>,
    fonts_charge: Charge,
}

impl TextStyles {
    /// No style yet, for a Workbook with the Normal font `normal`; `prefix` is
    /// a name without references.
    pub(super) fn new(normal: &Font, fidelity: StyleFidelity, prefix: String) -> Self {
        Self {
            prefix,
            normal: normal.clone(),
            fidelity,
            ids: HashMap::new(),
            ids_charge: Charge::default(),
            xml: String::new(),
            xml_charge: Charge::default(),
            fonts: Vec::new(),
            fonts_charge: Charge::default(),
        }
    }

    /// The number of the style of a run with the whole Font `font`, adding it
    /// if it is new.
    ///
    /// # Errors
    ///
    /// Those of the Font of a Style; [`truncate`](Self::truncate) then
    /// forgets what is half added.
    fn add(&mut self, font: &Font, budget: &mut MemoryBudget) -> Result<usize> {
        validate_font(font)?;
        if let Some(name) = &font.name {
            check_font_name(name)?;
        }
        let mut properties = run_properties(font, self.fidelity)?;
        // The key kept holds the bytes accounted for it, its length.
        properties.shrink_to_fit();
        if let Some(&id) = self.ids.get(&properties) {
            return Ok(id);
        }
        let id = self.ids.len() + 1;
        let prefix = &self.prefix;
        let style = format!(
            "<style:style style:name=\"{prefix}{id}\" style:family=\"text\">{properties}\
             </style:style>"
        );
        self.xml_charge.push_str(&mut self.xml, &style, budget)?;
        if let Some(name) = font.name.as_ref().filter(|name| !self.fonts.contains(name)) {
            budget.reserve(name.len())?;
            let name = name.as_str().to_owned();
            let bytes = name.len();
            if let Err(error) = self.fonts_charge.push(&mut self.fonts, name, budget) {
                budget.release(bytes);
                return Err(error);
            }
        }
        self.ids_charge.add(budget, properties.len())?;
        self.ids_charge
            .insert(&mut self.ids, properties, id, budget)?;
        Ok(id)
    }

    /// The styles so far, for [`truncate`](Self::truncate).
    pub(super) fn mark(&self) -> Mark {
        Mark {
            ids: self.ids.len(),
            xml: self.xml.len(),
            fonts: self.fonts.len(),
        }
    }

    /// Forgets what was added after `mark` and gives it back to the Memory
    /// Budget: a refused row has no effect (spec §8.2).
    pub(super) fn truncate(&mut self, Mark { ids, xml, fonts }: Mark, budget: &mut MemoryBudget) {
        if self.ids.len() > ids {
            self.ids.retain(|properties, id| {
                let keep = *id <= ids;
                if !keep {
                    self.ids_charge.give_back(budget, properties.len());
                }
                keep
            });
        }
        self.xml.truncate(xml);
        for name in self.fonts.drain(fonts..) {
            budget.release(name.len());
        }
    }

    /// The `style:style` elements.
    pub(super) fn xml(&self) -> &str {
        &self.xml
    }

    /// The fonts to declare.
    pub(super) fn fonts(&self) -> &[String] {
        &self.fonts
    }

    /// The `<text:p>` elements of `rich`, which XML 1.0 can hold, in a Cell
    /// whose Style has the Font `style`: as those of a String, with each run
    /// that has a Font in a `text:span`.
    ///
    /// # Errors
    ///
    /// Those of the Font of a Style.
    pub(super) fn paragraphs(
        &mut self,
        rich: &RichText,
        style: Option<&Font>,
        budget: &mut MemoryBudget,
    ) -> Result<String> {
        let cell = Font::of_cell(style, &self.normal);
        let mut xml = String::from("<text:p>");
        let mut after_cr = false;
        for run in rich.runs().iter().filter(|run| !run.text.is_empty()) {
            let style = match &run.font {
                Some(font) => Some(self.add(&font.over(&cell), budget)?),
                None => None,
            };
            // A CR LF is one end of a line across two runs too.
            let text = run.text.as_str();
            let text = text.strip_prefix('\n').filter(|_| after_cr).unwrap_or(text);
            after_cr = run.text.ends_with('\r');
            let text = text.replace("\r\n", "\n").replace('\r', "\n");
            for (at, line) in text.split('\n').enumerate() {
                if at > 0 {
                    xml.push_str("</text:p><text:p>");
                }
                match style {
                    Some(id) if !line.is_empty() => {
                        let prefix = &self.prefix;
                        let _ = write!(xml, "<text:span text:style-name=\"{prefix}{id}\">");
                        push_line(&mut xml, line);
                        xml.push_str("</text:span>");
                    }
                    _ => push_line(&mut xml, line),
                }
            }
        }
        xml.push_str("</text:p>");
        Ok(xml)
    }
}
