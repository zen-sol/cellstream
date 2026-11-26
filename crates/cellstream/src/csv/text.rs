//! The text of a csv output: the records with their fields quoted where
//! needed, and the `sep=` line (spec §9.4).

use crate::options::{CsvOptions, LineEnding};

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
            delimiter: options.delimiter.unwrap_or(','),
            enclosure: options.enclosure,
            escape: options.escape,
            line_ending: match options.line_ending {
                LineEnding::CrLf => "\r\n",
                LineEnding::Lf => "\n",
                LineEnding::Cr => "\r",
            },
            sep_line: options.sep_line,
            escape_formulas: options.escape_formulas,
        }
    }

    /// Appends to `out` the `sep=` line with the delimiter when `sepLine`
    /// is on, and nothing otherwise; it comes after the BOM and before the
    /// first record (spec §9.4).
    pub(crate) fn sep_line(&self, out: &mut String) {
        if self.sep_line {
            out.push_str("sep=");
            out.push(self.delimiter);
            out.push_str(self.line_ending);
        }
    }

    /// Appends to `out` the record of `fields`, line ending included, for
    /// any record but the first line of the file.
    pub(crate) fn record<'a>(
        &self,
        fields: impl IntoIterator<Item = Field<&'a str>>,
        out: &mut String,
    ) {
        self.write_record(fields, false, out);
    }

    /// Appends to `out` the first record of the file: as
    /// [`Text::record`], but a first field that starts with `ID` (SYLK) or
    /// `sep=` goes between enclosures, also after a `sep=` line (spec §9.4,
    /// Q11 and 5.10).
    pub(crate) fn first_record<'a>(
        &self,
        fields: impl IntoIterator<Item = Field<&'a str>>,
        out: &mut String,
    ) {
        self.write_record(fields, true, out);
    }

    fn write_record<'a>(
        &self,
        fields: impl IntoIterator<Item = Field<&'a str>>,
        first: bool,
        out: &mut String,
    ) {
        for (index, field) in fields.into_iter().enumerate() {
            if index > 0 {
                out.push(self.delimiter);
            }
            let protect = first && index == 0;
            match field {
                Field::Empty => {}
                Field::String(text)
                    if self.escape_formulas
                        && text.starts_with(['=', '+', '-', '@', '\t', '\r']) =>
                {
                    self.field(&format!("'{text}"), protect, out);
                }
                Field::String(text) | Field::Other(text) => self.field(text, protect, out),
            }
        }
        out.push_str(self.line_ending);
    }

    /// Appends `text` to `out`, between enclosures only when it must be
    /// (spec §9.4, Q11); `protect` for the first field of the file.
    fn field(&self, text: &str, protect: bool, out: &mut String) {
        let sylk_or_sep = || {
            text.starts_with("ID")
                || text
                    .get(..4)
                    .is_some_and(|start| start.eq_ignore_ascii_case("sep="))
        };
        if !(self.must_quote(text) || protect && sylk_or_sep()) {
            out.push_str(text);
            return;
        }
        out.push(self.enclosure);
        for c in text.chars() {
            match self.escape {
                // Q3: escape and enclosure, and the escape doubled.
                Some(escape) if c == self.enclosure || c == escape => out.push(escape),
                None if c == self.enclosure => out.push(self.enclosure),
                _ => {}
            }
            out.push(c);
        }
        out.push(self.enclosure);
    }

    /// `true` when `text` has the delimiter, the enclosure, CR or LF, or
    /// starts or ends with a space or tab.
    fn must_quote(&self, text: &str) -> bool {
        let space = |c: char| c == ' ' || c == '\t';
        text.starts_with(space)
            || text.ends_with(space)
            || text.contains([self.delimiter, self.enclosure, '\r', '\n'])
            || self.escape.is_some_and(|escape| text.contains(escape))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The record of `fields` with `options`.
    fn record(fields: &[Field<&str>], options: &CsvOptions) -> String {
        let mut out = String::new();
        Text::new(options).record(fields.iter().copied(), &mut out);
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
            Text::new(options).first_record([Field::String(text), Field::String(text)], &mut out);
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
        Text::new(&options).first_record([Field::Empty, Field::String("ID")], &mut out);
        assert_eq!(out, ",ID\r\n");
    }

    // Spec §9.4: `sepLine` writes `sep=` and the delimiter, `,` when it is
    // null, ended by `lineEnding`; nothing without `sepLine`.
    #[test]
    fn sep_line_writes_the_delimiter() {
        let sep_line = |options: &CsvOptions| {
            let mut out = String::new();
            Text::new(options).sep_line(&mut out);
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
        use crate::memory::MemoryBudget;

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
            text.sep_line(&mut out);
            for (index, row) in rows.iter().enumerate() {
                let fields = row.iter().copied().map(Field::String);
                if index == 0 {
                    text.first_record(fields, &mut out);
                } else {
                    text.record(fields, &mut out);
                }
            }
            let mut budget = MemoryBudget::new(MemoryBudget::MIN).unwrap();
            let mut tokenizer = Tokenizer::new(out.as_bytes(), &options).unwrap();
            let mut read = Vec::new();
            while let Some(record) = tokenizer.next_record(&mut budget).unwrap() {
                read.push(record.fields().map(str::to_owned).collect::<Vec<_>>());
            }
            assert_eq!(read, rows, "{options:?}\n{out:?}");
        }
    }
}
