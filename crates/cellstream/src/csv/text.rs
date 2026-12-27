//! The text of a csv output: the records with their fields quoted where
//! needed, and the `sep=` line (spec §9.4).

use crate::error::Result;
use crate::options::CsvOptions;

/// One field of a record, with its text `T`: a `&str`, or where the writer
/// keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field<T> {
    /// A missing Cell, or an Empty one: an empty field.
    Empty,
    /// The text of a String, which `escapeFormulas` protects.
    String(T),
    /// The text of any other Value, never touched by `escapeFormulas`.
    Other(T),
}

impl<T> Field<T> {
    /// The same field with its text changed by `f`.
    pub(crate) fn map<U>(self, f: impl FnOnce(T) -> U) -> Field<U> {
        match self {
            Self::Empty => Field::Empty,
            Self::String(text) => Field::String(f(text)),
            Self::Other(text) => Field::Other(f(text)),
        }
    }
}

/// Whether a spreadsheet can take `text` for a Formula (spec §9.4, Q11).
pub(crate) fn looks_like_formula(text: &str) -> bool {
    text.starts_with(['=', '+', '-', '@', '\t', '\r'])
}

/// The text of the records of a csv, with the options of the writer.
pub(crate) struct Text {
    delimiter: char,
    enclosure: char,
    escape: Option<char>,
    line_ending: &'static str,
    sep_line: bool,
    escape_formulas: bool,
}

impl Text {
    /// The text with the options of a csv writer.
    pub(crate) fn new(options: &CsvOptions) -> Self {
        Self {
            delimiter: options.delimiter_or_comma(),
            enclosure: options.enclosure,
            escape: options.escape,
            line_ending: options.line_ending.as_str(),
            sep_line: options.sep_line,
            escape_formulas: options.escape_formulas,
        }
    }

    /// Appends with `push` the `sep=` line with the delimiter when `sepLine`
    /// is on, and nothing otherwise; it comes after the BOM and before the
    /// first record (spec §9.4).
    ///
    /// # Errors
    ///
    /// The first error of `push`.
    pub(crate) fn sep_line(&self, push: &mut impl FnMut(&str) -> Result<()>) -> Result<()> {
        if self.sep_line {
            push("sep=")?;
            push(self.delimiter.encode_utf8(&mut [0; 4]))?;
            push(self.line_ending)?;
        }
        Ok(())
    }

    /// Appends with `push` the record of `fields`, line ending included,
    /// for any record but the first line of the file.
    ///
    /// # Errors
    ///
    /// The first error of `push`.
    pub(crate) fn record<'a>(
        &self,
        fields: impl IntoIterator<Item = Field<&'a str>>,
        push: &mut impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        self.write_record(fields, false, push)
    }

    /// Appends with `push` the first record of the file: as
    /// [`Text::record`], but a first field that starts with `ID` (SYLK) or
    /// `sep=` goes between enclosures, also after a `sep=` line (spec §9.4,
    /// Q11 and 5.10).
    ///
    /// # Errors
    ///
    /// The first error of `push`.
    pub(crate) fn first_record<'a>(
        &self,
        fields: impl IntoIterator<Item = Field<&'a str>>,
        push: &mut impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        self.write_record(fields, true, push)
    }

    fn write_record<'a>(
        &self,
        fields: impl IntoIterator<Item = Field<&'a str>>,
        first: bool,
        push: &mut impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        for (index, field) in fields.into_iter().enumerate() {
            if index > 0 {
                push(self.delimiter.encode_utf8(&mut [0; 4]))?;
            }
            let protect = first && index == 0;
            match field {
                Field::Empty => {}
                Field::String(text) => self.string_field(text, protect, push)?,
                Field::Other(text) => self.field("", text, protect, push)?,
            }
        }
        push(self.line_ending)
    }

    /// Appends with `push` the field of a String, which `escapeFormulas`
    /// protects (spec §9.4, Q11), as [`Text::field`].
    ///
    /// # Errors
    ///
    /// The first error of `push`.
    pub(crate) fn string_field(
        &self,
        text: &str,
        protect: bool,
        push: &mut impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        let prefix = if self.escape_formulas && looks_like_formula(text) {
            "'"
        } else {
            ""
        };
        self.field(prefix, text, protect, push)
    }

    /// Appends with `push` the field of `prefix` followed by `text`, between
    /// enclosures only when it must be (spec §9.4, Q11); `protect` for the
    /// first field of the file.
    ///
    /// # Errors
    ///
    /// The first error of `push`.
    pub(crate) fn field(
        &self,
        prefix: &str,
        text: &str,
        protect: bool,
        push: &mut impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        let sylk_or_sep = || {
            prefix.is_empty()
                && (text.starts_with("ID")
                    || text
                        .get(..4)
                        .is_some_and(|start| start.eq_ignore_ascii_case("sep=")))
        };
        if !(self.must_quote(prefix, text) || protect && sylk_or_sep()) {
            push(prefix)?;
            return push(text);
        }
        let mut bytes = [0; 4];
        let enclosure: &str = self.enclosure.encode_utf8(&mut bytes);
        push(enclosure)?;
        self.escaped(prefix, push)?;
        self.escaped(text, push)?;
        push(enclosure)
    }

    /// Appends with `push` `text` between enclosures, its enclosures and
    /// escapes escaped.
    fn escaped(&self, text: &str, push: &mut impl FnMut(&str) -> Result<()>) -> Result<()> {
        let mut start = 0;
        for (at, c) in text.char_indices() {
            let before = match self.escape {
                // Q3: escape and enclosure, and the escape doubled.
                Some(escape) if c == self.enclosure || c == escape => escape,
                None if c == self.enclosure => self.enclosure,
                _ => continue,
            };
            push(&text[start..at])?;
            push(before.encode_utf8(&mut [0; 4]))?;
            start = at;
        }
        push(&text[start..])
    }

    /// `true` when `prefix` followed by `text` has the delimiter, the
    /// enclosure, CR or LF, or starts or ends with a space or tab.
    pub(crate) fn must_quote(&self, prefix: &str, text: &str) -> bool {
        let space = |c: char| c == ' ' || c == '\t';
        let special = |text: &str| {
            text.contains([self.delimiter, self.enclosure, '\r', '\n'])
                || self.escape.is_some_and(|escape| text.contains(escape))
        };
        let mut chars = prefix.chars().chain(text.chars());
        chars.next().is_some_and(space)
            || chars.next_back().is_some_and(space)
            || special(prefix)
            || special(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::LineEnding;

    /// A `push` that appends to `out`.
    fn into(out: &mut String) -> impl FnMut(&str) -> Result<()> + '_ {
        move |piece| {
            out.push_str(piece);
            Ok(())
        }
    }

    /// The record of `fields` with `options`.
    fn record(fields: &[Field<&str>], options: &CsvOptions) -> String {
        let mut out = String::new();
        Text::new(options)
            .record(fields.iter().copied(), &mut into(&mut out))
            .unwrap();
        out
    }

    // Spec §9.4: the fields are separated by the delimiter, `,` when it is
    // null, and every record ends with `lineEnding`, CRLF by default.
    #[test]
    fn a_record_joins_its_fields_and_ends_with_the_line_ending() {
        let fields = [Field::String("a"), Field::Empty, Field::Other("1")];
        assert_eq!(record(&fields, &CsvOptions::default()), "a,,1\r\n");
        assert_eq!(
            record(
                &fields,
                &CsvOptions::default()
                    .delimiter(';')
                    .line_ending(LineEnding::Lf)
            ),
            "a;;1\n"
        );
        assert_eq!(
            record(&fields, &CsvOptions::default().line_ending(LineEnding::Cr)),
            "a,,1\r"
        );
    }

    // Spec §9.4 (Q11): minimal quoting, only with the delimiter, the
    // enclosure, CR, LF, or a space or tab at either end; an enclosure
    // inside is doubled.
    #[test]
    fn a_field_is_quoted_only_when_it_must_be() {
        let options = CsvOptions::default();
        let quoted = [
            ("a,b", "\"a,b\""),
            ("say \"hi\"", "\"say \"\"hi\"\"\""),
            ("a\rb", "\"a\rb\""),
            ("a\nb", "\"a\nb\""),
            (" a", "\" a\""),
            ("a ", "\"a \""),
            ("\ta", "\"\ta\""),
            ("a\t", "\"a\t\""),
            ("\"", "\"\"\"\""),
        ];
        for (text, field) in quoted {
            assert_eq!(
                record(&[Field::String(text)], &options),
                format!("{field}\r\n"),
                "{text:?}"
            );
        }
        // Not quoted: a space or tab inside, a semicolon with `,`, a
        // backslash with the escape off, an apostrophe.
        for text in ["a b", "a\tb", "a;b", "a\\b", "it's", "é😀"] {
            assert_eq!(
                record(&[Field::Other(text)], &options),
                format!("{text}\r\n")
            );
        }
        // The delimiter and the enclosure of the options.
        assert_eq!(
            record(
                &[Field::String("a;b"), Field::String("a,'b'")],
                &CsvOptions::default().delimiter(';').enclosure('\'')
            ),
            "'a;b';'a,''b'''\r\n"
        );
    }

    // Spec §9.4 (Q3): with the escape on, an enclosure inside is written as
    // escape and enclosure, the escape is doubled, and a field with the
    // escape is quoted.
    #[test]
    fn the_escape_replaces_the_doubled_enclosure() {
        let options = CsvOptions::default().escape('\\');
        let fields = [
            Field::String("say \"hi\""),
            Field::String("a\\b"),
            Field::String("\\\""),
            Field::Other("ab"),
        ];
        assert_eq!(
            record(&fields, &options),
            "\"say \\\"hi\\\"\",\"a\\\\b\",\"\\\\\\\"\",ab\r\n"
        );
    }

    // Spec §9.4 (Q11): `escapeFormulas` puts `'` before a String that starts
    // with `=`, `+`, `-`, `@`, tab or CR, never before another Value; the
    // field is then quoted as usual.
    #[test]
    fn escape_formulas_protects_only_the_strings() {
        let options = CsvOptions::default().escape_formulas(true);
        let fields = [
            Field::String("=1+1"),
            Field::String("+1"),
            Field::String("-1"),
            Field::String("@SUM(A1)"),
            Field::String("\tx"),
            Field::String("\rx"),
            Field::String("=a,b"),
            Field::String("a=1"),
            Field::String(""),
            Field::Other("-1"),
        ];
        assert_eq!(
            record(&fields, &options),
            "'=1+1,'+1,'-1,'@SUM(A1),'\tx,\"'\rx\",\"'=a,b\",a=1,,-1\r\n"
        );
        // Off by default.
        assert_eq!(
            record(&[Field::String("=1+1")], &CsvOptions::default()),
            "=1+1\r\n"
        );
    }

    // Spec §9.4 (Q11): the first field of the file goes between enclosures
    // when it starts with `ID` (SYLK) or with `sep=` in any case, also with
    // `sepLine` (5.10); not in the other fields or records.
    #[test]
    fn the_first_field_of_the_file_is_quoted_against_sylk_and_sep() {
        let first = |text: &str, options: &CsvOptions| {
            let mut out = String::new();
            Text::new(options)
                .first_record(
                    [Field::String(text), Field::String(text)],
                    &mut into(&mut out),
                )
                .unwrap();
            out
        };
        let options = CsvOptions::default();
        assert_eq!(first("ID", &options), "\"ID\",ID\r\n");
        assert_eq!(first("IDENTITY", &options), "\"IDENTITY\",IDENTITY\r\n");
        assert_eq!(first("sep=;", &options), "\"sep=;\",sep=;\r\n");
        assert_eq!(first("SeP=", &options), "\"SeP=\",SeP=\r\n");
        assert_eq!(
            first("ID", &CsvOptions::default().sep_line(true)),
            "\"ID\",ID\r\n"
        );
        // `ID` is matched as is, `sep=` only at the start.
        assert_eq!(first("id", &options), "id,id\r\n");
        assert_eq!(first("Id", &options), "Id,Id\r\n");
        assert_eq!(first("a sep=", &options), "a sep=,a sep=\r\n");
        assert_eq!(first("sep", &options), "sep,sep\r\n");
        // The other records.
        assert_eq!(
            record(&[Field::String("ID"), Field::String("sep=;")], &options),
            "ID,sep=;\r\n"
        );
        // An empty first field: nothing to quote.
        let mut out = String::new();
        Text::new(&options)
            .first_record([Field::Empty, Field::String("ID")], &mut into(&mut out))
            .unwrap();
        assert_eq!(out, ",ID\r\n");
    }

    // Spec §9.4: `sepLine` writes `sep=` and the delimiter, `,` when it is
    // null, ended by `lineEnding`; nothing without `sepLine`.
    #[test]
    fn sep_line_writes_the_delimiter() {
        let sep_line = |options: &CsvOptions| {
            let mut out = String::new();
            Text::new(options).sep_line(&mut into(&mut out)).unwrap();
            out
        };
        assert_eq!(sep_line(&CsvOptions::default()), "");
        assert_eq!(sep_line(&CsvOptions::default().sep_line(true)), "sep=,\r\n");
        assert_eq!(
            sep_line(
                &CsvOptions::default()
                    .sep_line(true)
                    .delimiter('\t')
                    .line_ending(LineEnding::Lf)
            ),
            "sep=\t\n"
        );
    }

    // Spec §9.4: what the writer quotes, the reader reads back the same,
    // `sep=` line and first field included, with the options of both.
    #[test]
    fn the_tokenizer_reads_back_the_fields() {
        use crate::csv::tokenizer::Tokenizer;
        use crate::memory;

        let rows: [&[&str]; 4] = [
            &["sep=;", "ID", " a ", "\t"],
            &["ID;x", "a,b", "say \"hi\"", "a\\b"],
            &["\\\"", "\r\n", "\r", "\n\"x"],
            &["", "sep=,", "'", "a"],
        ];
        let options = [
            CsvOptions::default(),
            CsvOptions::default()
                .sep_line(true)
                .line_ending(LineEnding::Lf),
            CsvOptions::default()
                .escape('\\')
                .line_ending(LineEnding::Cr),
            CsvOptions::default().delimiter(';').enclosure('\''),
        ];
        for options in options {
            let text = Text::new(&options);
            let mut out = String::new();
            {
                let push = &mut into(&mut out);
                text.sep_line(push).unwrap();
                for (index, row) in rows.iter().enumerate() {
                    let fields = row.iter().copied().map(Field::String);
                    if index == 0 {
                        text.first_record(fields, push).unwrap();
                    } else {
                        text.record(fields, push).unwrap();
                    }
                }
            }
            let mut budget = memory::budget();
            let mut tokenizer = Tokenizer::new(out.as_bytes(), &options).unwrap();
            let mut read = Vec::new();
            while let Some(record) = tokenizer.next_record(&mut budget).unwrap() {
                read.push(record.fields().map(str::to_owned).collect::<Vec<_>>());
            }
            assert_eq!(read, rows, "{options:?}\n{out:?}");
        }
    }
}
