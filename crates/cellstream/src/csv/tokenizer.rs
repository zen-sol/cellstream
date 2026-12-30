//! The tokenizer of a csv: the characters of the decoder as records and
//! fields (spec §9.4).

use std::io::Read;

use super::Encoding;
use super::decoder::Decoder;
use crate::error::{Error, ErrorKind, Location, Result};
use crate::memory::{Charge, MemoryBudget};
use crate::options::{CsvOptions, LineEnding};

/// The records of a csv input, one at a time.
pub(crate) struct Tokenizer<R> {
    decoder: Decoder<R>,
    /// The text of the fields of the current record, one after the other.
    text: String,
    /// The end of each field of the current record in `text`, and the
    /// 0-based physical line where the field starts (spec §9.4 Q5).
    ends: Vec<(usize, u64)>,
    /// The Memory Budget held by `text` and by `ends`; the buffers are
    /// reused by every record.
    text_charge: Charge,
    ends_charge: Charge,
    /// The index of the next record.
    next_record: u64,
    delimiter: char,
    enclosure: char,
    escape: Option<char>,
    /// The first line has to be read as a possible `sep=` line.
    sep_line_pending: bool,
    /// The characters of a first line that is not a `sep=` line.
    replay: Replay,
    /// For Editing: where the current record and each of its delimiters or
    /// its line end stop in the bytes that the decoder keeps.
    start: usize,
    stops: Vec<usize>,
    stops_charge: Charge,
    /// The CR or LF that ended the last line, `None` at the end of the input.
    line_end: Option<char>,
}

/// The characters of a first line read as a possible `sep=` line and not
/// consumed, given again in order. The ASCII spaces are counted, so that a
/// line of spaces takes no memory.
#[derive(Default)]
struct Replay {
    leading: u64,
    /// At most `sep=` and X.
    middle: Vec<char>,
    /// How much of `middle` is given.
    given: usize,
    trailing: u64,
    /// The character that ended the match, `None` at the end of the input.
    last: Option<char>,
}

impl Replay {
    fn next(&mut self) -> Option<char> {
        if self.leading > 0 {
            self.leading -= 1;
            return Some(' ');
        }
        if let Some(&character) = self.middle.get(self.given) {
            self.given += 1;
            return Some(character);
        }
        if self.trailing > 0 {
            self.trailing -= 1;
            return Some(' ');
        }
        self.last.take()
    }
}

/// Where the tokenizer is in a field.
#[derive(Clone, Copy)]
enum State {
    /// Outside an enclosure.
    Plain,
    /// Inside an enclosure.
    Enclosed,
    /// After an enclosure inside an enclosure: the end of the enclosure, or
    /// the first of a doubled enclosure.
    EnclosureInEnclosed,
    /// After an escape inside an enclosure.
    EscapeInEnclosed,
}

/// A record of the csv: its index and its fields.
pub(crate) struct Record<'a> {
    index: u64,
    text: &'a str,
    ends: &'a [(usize, u64)],
    /// For Editing, as in the [`Tokenizer`].
    pub(crate) start: usize,
    pub(crate) stops: &'a [usize],
    pub(crate) line_end: Option<char>,
    /// The bytes kept, up to the end of the record.
    pub(crate) bytes: &'a [u8],
}

impl Record<'_> {
    /// The 0-based index of the record (spec §9.4 Q9).
    pub(crate) fn index(&self) -> u64 {
        self.index
    }

    /// The 0-based physical line where field `field` starts (spec §9.4
    /// Q5), as the decoder counted it: not from the text of the fields,
    /// where an escape may join a CR and a LF of two lines.
    pub(crate) fn line(&self, field: usize) -> u64 {
        self.ends[field].1
    }

    /// The fields, in order.
    pub(crate) fn fields(&self) -> impl Iterator<Item = &str> {
        let mut start = 0;
        self.ends.iter().map(move |&(end, _)| {
            let field = &self.text[start..end];
            start = end;
            field
        })
    }
}

impl<R: Read> Tokenizer<R> {
    /// A tokenizer of `source` with the options of `options`, checked here
    /// (spec §9.4).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`](crate::ErrorKind::Usage) for invalid options.
    pub(crate) fn new(source: R, options: &CsvOptions) -> Result<Self> {
        let decoder = Decoder::new(source, options.read_encoding()?);
        Ok(Self::of(decoder, options))
    }

    fn of(decoder: Decoder<R>, options: &CsvOptions) -> Self {
        Self {
            decoder,
            text: String::new(),
            ends: Vec::new(),
            text_charge: Charge::default(),
            ends_charge: Charge::default(),
            next_record: 0,
            delimiter: options.delimiter_or_comma(),
            enclosure: options.enclosure,
            escape: options.escape,
            // Spec §9.4: only with a null delimiter.
            sep_line_pending: options.delimiter.is_none(),
            replay: Replay::default(),
            start: 0,
            stops: Vec::new(),
            stops_charge: Charge::default(),
            line_end: None,
        }
    }

    /// A tokenizer for Editing of `source`, past its BOM and in its
    /// `encoding`, with the options already checked. It looks for no `sep=`
    /// line: [`first_line`](Self::first_line) found it, and
    /// [`skip_line`](Self::skip_line) passes it.
    pub(crate) fn tracking(source: R, options: &CsvOptions, encoding: Encoding) -> Self {
        let mut tokenizer = Self::of(Decoder::tracking(source, encoding), options);
        tokenizer.sep_line_pending = false;
        tokenizer
    }

    /// Reads the first line, for Editing: the delimiter of a `sep=` line, if
    /// it is one, and the CR, LF or both that end it (spec §9.6).
    pub(crate) fn first_line(
        mut self,
        budget: &mut MemoryBudget,
    ) -> Result<(Option<char>, Option<LineEnding>)> {
        let mut delimiter = None;
        if self.sep_line_pending {
            self.sep_line_pending = false;
            if self.read_sep_line()? {
                delimiter = Some(self.delimiter);
            }
        }
        if delimiter.is_none() {
            self.next_record(budget)?;
        }
        let ending = match self.line_end {
            Some('\r') if self.decoder.next_char()? == Some('\n') => Some(LineEnding::CrLf),
            Some('\r') => Some(LineEnding::Cr),
            Some(_) => Some(LineEnding::Lf),
            None => None,
        };
        self.text_charge.clear(budget);
        self.ends_charge.clear(budget);
        Ok((delimiter, ending))
    }

    /// Passes a line, the `sep=` one, and gives whether it has a line end.
    pub(crate) fn skip_line(&mut self) -> Result<bool> {
        loop {
            match self.decoder.next_char()? {
                Some(end @ ('\r' | '\n')) => {
                    self.line_end = Some(end);
                    return Ok(true);
                }
                Some(_) => {}
                None => return Ok(false),
            }
        }
    }

    /// The bytes kept and not forgotten.
    pub(crate) fn kept(&self) -> &[u8] {
        self.decoder.kept()
    }

    /// The bytes that the kept ones hold in memory.
    pub(crate) fn kept_capacity(&self) -> usize {
        self.decoder.kept_capacity()
    }

    /// Drops the bytes kept so far.
    pub(crate) fn forget(&mut self) {
        self.decoder.forget();
    }

    /// Gives the next record the index `index`: the limits of the indices
    /// cannot be reached in a test otherwise.
    #[cfg(test)]
    pub(crate) fn start_at(&mut self, index: u64) {
        self.next_record = index;
    }

    /// The next record, or `None` at the end of the input.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Corrupt`] for an invalid byte or an enclosure never
    ///   closed.
    /// - [`ErrorKind::MemoryBudgetExceeded`] when the record outgrows the
    ///   Memory Budget.
    /// - [`ErrorKind::Io`] when the input fails.
    pub(crate) fn next_record(&mut self, budget: &mut MemoryBudget) -> Result<Option<Record<'_>>> {
        self.text.clear();
        self.ends.clear();
        self.stops.clear();
        self.line_end = None;
        let mut started = false;
        let mut field_start = true;
        let mut state = State::Plain;
        // The physical line of the enclosure that opened the field.
        let mut opened = 0;
        // The physical line where the current field starts.
        let mut field_line = 0;
        loop {
            // Spec §9.4 Q5: an invalid byte, at its physical line, in the
            // current field.
            let character = self.next_char(!started).map_err(|error| {
                if error.kind() == ErrorKind::Corrupt {
                    error.map_location(|location| self.in_field(location))
                } else {
                    error
                }
            })?;
            let Some(character) = character else {
                if !started {
                    return Ok(None);
                }
                if matches!(state, State::Enclosed | State::EscapeInEnclosed) {
                    return Err(self.unclosed(opened));
                }
                break;
            };
            if !started {
                // The line before the first character: a line end there is
                // already counted (the LF of a CR LF is skipped).
                field_line = self.line() - u64::from(matches!(character, '\r' | '\n'));
            }
            started = true;
            match state {
                State::Enclosed if character == self.enclosure => {
                    state = State::EnclosureInEnclosed;
                    continue;
                }
                State::Enclosed if Some(character) == self.escape => {
                    state = State::EscapeInEnclosed;
                    continue;
                }
                // Spec §9.4 Q3: the escape and any character give that
                // character.
                State::Enclosed | State::EscapeInEnclosed => {
                    self.push_char(character, budget)?;
                    state = State::Enclosed;
                    continue;
                }
                // Spec §9.4: a doubled enclosure is one.
                State::EnclosureInEnclosed if character == self.enclosure => {
                    self.push_char(character, budget)?;
                    state = State::Enclosed;
                    continue;
                }
                State::EnclosureInEnclosed | State::Plain => state = State::Plain,
            }
            if character == self.delimiter {
                self.end_field(field_line, budget)?;
                field_line = self.line();
                field_start = true;
                continue;
            }
            match character {
                // Spec §9.4: CRLF, LF and CR end a record, also mixed.
                '\r' | '\n' => {
                    self.line_end = Some(character);
                    break;
                }
                _ if field_start && character == self.enclosure => {
                    state = State::Enclosed;
                    opened = self.decoder.line();
                }
                _ => self.push_char(character, budget)?,
            }
            field_start = false;
        }
        self.end_field(field_line, budget)?;
        let index = self.next_record;
        self.next_record += 1;
        Ok(Some(Record {
            index,
            text: &self.text,
            ends: &self.ends,
            start: self.start,
            stops: &self.stops,
            line_end: self.line_end,
            bytes: self.decoder.kept(),
        }))
    }

    /// The physical line of the next character: the decoder has already
    /// counted the line end of a first line given again.
    fn line(&self) -> u64 {
        let pending = matches!(self.replay.last, Some('\r' | '\n'));
        self.decoder.line() - u64::from(pending)
    }

    /// Appends `character` to the current field, within the Memory Budget
    /// (spec §9.4: the growth of a field is limited by the budget).
    fn push_char(&mut self, character: char, budget: &mut MemoryBudget) -> Result<()> {
        let mut bytes = [0; 4];
        let pushed =
            self.text_charge
                .push_str(&mut self.text, character.encode_utf8(&mut bytes), budget);
        pushed.map_err(|error| self.at_field(error))
    }

    /// `error` at the current field and physical line (spec §8: what is
    /// known when the error arises; §9.4 Q5).
    fn at_field(&self, error: Error) -> Error {
        let line = Location::default().with_line(self.decoder.line());
        error.with_location(self.in_field(line))
    }

    /// Ends the current field, which starts at the physical line `line`,
    /// within the Memory Budget.
    fn end_field(&mut self, line: u64, budget: &mut MemoryBudget) -> Result<()> {
        let end = (self.text.len(), line);
        let pushed = self.ends_charge.push(&mut self.ends, end, budget);
        pushed.map_err(|error| self.at_field(error))?;
        if self.decoder.is_tracking() {
            let stop = self.decoder.kept().len();
            let pushed = self.stops_charge.push(&mut self.stops, stop, budget);
            pushed.map_err(|error| self.at_field(error))?;
        }
        Ok(())
    }

    /// The [`ErrorKind::Corrupt`] of an enclosure opened at the physical
    /// line `line` and never closed, in the current field (spec §9.4 Q5).
    fn unclosed(&self, line: u64) -> Error {
        Error::new(
            ErrorKind::Corrupt,
            "the csv ends inside an enclosure that is never closed",
        )
        .with_location(self.in_field(Location::default().with_line(line)))
    }

    /// `location` with the current record as row and the current field as
    /// column, when they fit the indices of the API (spec §9.4 Q5).
    fn in_field(&self, mut location: Location) -> Location {
        if let Ok(row) = u32::try_from(self.next_record) {
            location = location.with_row(row);
        }
        if let Ok(column) = u16::try_from(self.ends.len()) {
            location = location.with_column(column);
        }
        location
    }

    /// The next character of the input; at the `record_start`, without the
    /// LF of a CR LF that ended the record before or the `sep=` line. The
    /// last character the decoder gave is then that line end.
    fn next_char(&mut self, record_start: bool) -> Result<Option<char>> {
        if self.sep_line_pending {
            self.sep_line_pending = false;
            self.read_sep_line()?;
        }
        if let Some(character) = self.replay.next() {
            return Ok(Some(character));
        }
        let after_cr = self.decoder.after_cr();
        if record_start {
            self.start = self.decoder.kept().len();
        }
        let mut character = self.decoder.next_char()?;
        if record_start && after_cr && character == Some('\n') {
            self.start = self.decoder.kept().len();
            character = self.decoder.next_char()?;
        }
        Ok(character)
    }

    /// Reads the first line as a `sep=X` line: ASCII spaces, `sep` in any
    /// case, `=`, the delimiter X, ASCII spaces and a line end or the end
    /// of the input (spec §9.4 Q14). A line that matches is consumed and
    /// gives the delimiter; otherwise its characters are given again.
    /// Whether the line is one, consumed.
    fn read_sep_line(&mut self) -> Result<bool> {
        let mut replay = Replay::default();
        let mut character = self.decoder.next_char()?;
        while character == Some(' ') {
            replay.leading += 1;
            character = self.decoder.next_char()?;
        }
        for expected in ['s', 'e', 'p', '='] {
            match character {
                Some(found) if found.eq_ignore_ascii_case(&expected) => {
                    replay.middle.push(found);
                    character = self.decoder.next_char()?;
                }
                _ => {
                    replay.last = character;
                    self.replay = replay;
                    return Ok(false);
                }
            }
        }
        // Spec §9.4: X is the character right after `=`, also a space (5.5).
        let delimiter = match character {
            Some(found) if found != '\r' && found != '\n' => found,
            _ => {
                replay.last = character;
                self.replay = replay;
                return Ok(false);
            }
        };
        replay.middle.push(delimiter);
        character = self.decoder.next_char()?;
        while character == Some(' ') {
            replay.trailing += 1;
            character = self.decoder.next_char()?;
        }
        // Spec §9.4 Q4: X is a valid delimiter, ASCII and other than the
        // enclosure and the escape.
        let valid =
            delimiter.is_ascii() && delimiter != self.enclosure && Some(delimiter) != self.escape;
        let found = valid && matches!(character, None | Some('\r' | '\n'));
        if found {
            self.delimiter = delimiter;
            self.line_end = character;
        } else {
            replay.last = character;
            self.replay = replay;
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory;

    /// The fields of every record of `input`, with `options`.
    fn records(input: &str, options: &CsvOptions) -> Result<Vec<Vec<String>>> {
        let mut budget = crate::memory::budget();
        let mut tokenizer = Tokenizer::new(input.as_bytes(), options)?;
        let mut records = Vec::new();
        while let Some(record) = tokenizer.next_record(&mut budget)? {
            assert_eq!(record.index(), u64::try_from(records.len()).unwrap());
            records.push(record.fields().map(str::to_owned).collect());
        }
        Ok(records)
    }

    /// The records of `input` with the default options.
    fn plain(input: &str) -> Vec<Vec<String>> {
        records(input, &CsvOptions::default()).unwrap()
    }

    // Spec §9.4: CRLF, LF and CR end a record, also mixed; LF then CR is an
    // empty record (fixture csv-probes); no line end after the last record.
    #[test]
    fn crlf_lf_and_cr_end_a_record() {
        assert_eq!(
            plain("a,b\r\nc\nd,,e\rf\n\rg"),
            [
                vec!["a", "b"],
                vec!["c"],
                vec!["d", "", "e"],
                vec!["f"],
                vec![""],
                vec!["g"],
            ]
        );
        assert_eq!(plain("a\r\n"), [["a"]]);
    }

    // Spec §9.4: the LF of a CR LF is skipped only after a CR that ended a
    // record or the sep= line: also after a first line given again, never
    // inside an enclosure or after an enclosed CR.
    #[test]
    fn only_the_lf_of_a_crlf_that_ends_a_record_is_skipped() {
        assert_eq!(plain("sep\r\nb"), [["sep"], ["b"]]);
        assert_eq!(plain("sep=;\r\na;b\r\n"), [["a", "b"]]);
        assert_eq!(plain("\r\nb"), [[""], ["b"]]);
        assert_eq!(
            plain("\"a\r\"\nb,\"\r\n\"\r\n"),
            [vec!["a\r"], vec!["b", "\r\n"]]
        );
    }

    // Spec §9.4: an enclosed field keeps delimiters, doubled quotes as one,
    // and CR, LF and CR LF as they are; `""` is an empty field.
    #[test]
    fn an_enclosed_field_keeps_its_delimiters_quotes_and_line_ends() {
        assert_eq!(
            plain("\"a,b\",\"say \"\"hi\"\"\",\"\"\r\n\"1\r\n2\n3\r4\",x"),
            [vec!["a,b", "say \"hi\"", ""], vec!["1\r\n2\n3\r4", "x"]]
        );
    }

    // Spec §9.4 Q5: the physical line of each field, with the line ends
    // inside enclosures (CR LF as one), after a consumed sep= line, and at
    // the end of the input without a line end.
    #[test]
    fn a_record_gives_the_physical_line_of_each_field() {
        let mut budget = memory::budget();
        let input = "sep=,\r\na\r\nb,\"1\r\n2\n3\r4\",\"\",c\r\n\"x\ny\",z";
        let mut tokenizer = Tokenizer::new(input.as_bytes(), &CsvOptions::default()).unwrap();
        let mut lines = Vec::new();
        while let Some(record) = tokenizer.next_record(&mut budget).unwrap() {
            let count = record.fields().count();
            lines.push(
                (0..count)
                    .map(|field| record.line(field))
                    .collect::<Vec<_>>(),
            );
        }
        assert_eq!(lines, [vec![1], vec![2, 2, 5, 5], vec![6, 7]]);
    }

    /// The physical line of each field of each record of `input`.
    fn field_lines(input: &str, options: &CsvOptions) -> Vec<Vec<u64>> {
        let mut budget = memory::budget();
        let mut tokenizer = Tokenizer::new(input.as_bytes(), options).unwrap();
        let mut lines = Vec::new();
        while let Some(record) = tokenizer.next_record(&mut budget).unwrap() {
            let count = record.fields().count();
            lines.push((0..count).map(|field| record.line(field)).collect());
        }
        lines
    }

    // Spec §9.4 Q5 and Q3: an escape between CR and LF makes them two
    // physical lines for the decoder, though the field holds a CR LF; a
    // first line given again keeps its line.
    #[test]
    fn an_escape_between_cr_and_lf_counts_two_physical_lines() {
        let escape = CsvOptions::default().escape('\\');
        assert_eq!(
            field_lines("\"a\r\\\nb\",c\nd", &escape),
            [vec![0, 2], vec![3]]
        );
        assert_eq!(
            field_lines("sep\n\"x\ny\",z", &CsvOptions::default()),
            [vec![0], vec![1, 2]]
        );
    }

    // Spec §9.4: the tolerance of Excel, as in the fixture csv-probes: the
    // text after a closing enclosure is appended, an enclosure that does not
    // open the field is a character, and nothing is trimmed.
    #[test]
    fn malformed_enclosures_are_tolerated_as_excel_does() {
        assert_eq!(
            plain("\"a\"b\"c\",\"a\" , \"a\",a\"\"b, x \r\n"),
            [["ab\"c\"", "a ", " \"a\"", "a\"\"b", " x "]]
        );
    }

    // Spec §9.4 and Q5: an enclosure never closed is Corrupt, where it was
    // opened: the record as row, the field as column, the physical line as
    // line.
    #[test]
    fn an_enclosure_never_closed_is_corrupt_where_it_opened() {
        let mut budget = memory::budget();
        let input = "a\r\n\"x\ny\",b,\"c\r\nd\r\n";
        let mut tokenizer = Tokenizer::new(input.as_bytes(), &CsvOptions::default()).unwrap();
        assert!(tokenizer.next_record(&mut budget).unwrap().is_some());
        let Err(error) = tokenizer.next_record(&mut budget) else {
            panic!("an unclosed enclosure is an error");
        };
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        let location = error.location();
        assert_eq!(
            (location.row(), location.column(), location.line()),
            (Some(1), Some(2), Some(2))
        );
        assert!(error.to_string().ends_with("(cell C2, line 3)"), "{error}");
    }

    // Spec §9.4 Q3: inside an enclosure the escape and any character give
    // that character; outside it is a character. Off by default, where the
    // backslash is a character (fixture csv-probes: `"a\"b"` gives `a\b"`).
    #[test]
    fn the_escape_gives_the_next_character_inside_an_enclosure() {
        let options = CsvOptions::default().escape('\\');
        assert_eq!(
            records(
                "\"a\\\"b\",\"c\\\\\",\"d\\,\\x\",e\\\"f,\"g\"\\h\n",
                &options
            )
            .unwrap(),
            [["a\"b", "c\\", "d,x", "e\\\"f", "g\\h"]]
        );
        assert_eq!(plain("\"a\\\"b\""), [["a\\b\""]]);
    }

    // Spec §9.4: explicit delimiter and enclosure.
    #[test]
    fn the_delimiter_and_the_enclosure_are_options() {
        let options = CsvOptions::default().delimiter(';').enclosure('\'');
        assert_eq!(
            records("'a;''b';\"c\";d,e\n", &options).unwrap(),
            [["a;'b", "\"c\"", "d,e"]]
        );
    }

    // Spec §9.4 Q14: with a null delimiter, a first line `sep=X` gives the
    // delimiter and is not a record; `sep` in any case, ASCII spaces before
    // it and after X, any line end or the end of the input (fixture
    // csv-probes), and X may be a space (5.5).
    #[test]
    fn a_sep_line_gives_the_delimiter_and_is_consumed() {
        assert_eq!(
            plain("sep=;\r\na;b,c\r\n1;2"),
            [vec!["a", "b,c"], vec!["1", "2"]]
        );
        assert_eq!(plain("SEP=|\na|b"), [["a", "b"]]);
        assert_eq!(plain("  sEp=\t  \ra\tb"), [["a", "b"]]);
        assert_eq!(plain("sep= \na b"), [["a", "b"]]);
        assert_eq!(plain("sep=,"), Vec::<Vec<String>>::new());
    }

    // Spec §9.4 Q14 and Q4: otherwise the first line is data: other spaces,
    // two characters, a tab before `sep`, an enclosed line, an X that cannot
    // be the delimiter (the enclosure, the escape, not ASCII), a `sep=` not
    // on the first line, an explicit delimiter.
    #[test]
    fn a_line_that_is_not_a_sep_line_is_data() {
        for (input, first) in [
            ("sep= ;\n", vec!["sep= ;"]),
            ("sep=;;\n", vec!["sep=;;"]),
            ("\tsep=;\n", vec!["\tsep=;"]),
            ("\"sep=;\"\n", vec!["sep=;"]),
            ("sep=\"\n", vec!["sep=\""]),
            ("sep=é\n", vec!["sep=é"]),
            ("sep=\n", vec!["sep="]),
            ("se\n", vec!["se"]),
            ("  sep=,\"a\nb\"\n", vec!["  sep=", "a\nb"]),
        ] {
            assert_eq!(plain(input)[0], first, "{input:?}");
        }
        assert_eq!(plain("a\nsep=;\n")[1], ["sep=;"]);
        let escape = CsvOptions::default().escape('\\');
        assert_eq!(records("sep=\\\n", &escape).unwrap(), [["sep=\\"]]);
        let explicit = CsvOptions::default().delimiter(';');
        assert_eq!(
            records("sep=;\na;b\n", &explicit).unwrap(),
            [vec!["sep=", ""], vec!["a", "b"]]
        );
    }

    // Spec §9.4: the BOM comes first and does not prevent the line; the
    // physical lines still count it.
    #[test]
    fn a_sep_line_after_the_bom_still_counts_as_a_physical_line() {
        let mut budget = memory::budget();
        let input = "\u{FEFF}sep=;\r\na;\"b\r\n";
        let mut tokenizer = Tokenizer::new(input.as_bytes(), &CsvOptions::default()).unwrap();
        let Err(error) = tokenizer.next_record(&mut budget) else {
            panic!("an unclosed enclosure is an error");
        };
        let location = error.location();
        assert_eq!(
            (location.row(), location.column(), location.line()),
            (Some(0), Some(1), Some(1))
        );
    }

    // Spec §9.4 Q5: an invalid byte names the record, the field and the
    // physical line where the decoder found it.
    #[test]
    fn an_invalid_byte_names_its_record_field_and_line() {
        let mut budget = memory::budget();
        let input = b"a\r\n\"b\nc\",d\xFF";
        let mut tokenizer = Tokenizer::new(&input[..], &CsvOptions::default()).unwrap();
        assert!(tokenizer.next_record(&mut budget).unwrap().is_some());
        let Err(error) = tokenizer.next_record(&mut budget) else {
            panic!("an invalid byte is an error");
        };
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert!(error.to_string().ends_with("(cell B2, line 3)"), "{error}");
    }

    // Spec §9.4 and §10.1: the growth of a field, and of the fields of a
    // record, is limited by the Memory Budget.
    #[test]
    fn a_record_beyond_the_memory_budget_is_an_error() {
        let huge_field = "a".repeat(crate::MIN_MEMORY_BUDGET + 1);
        let many_fields = ",".repeat(crate::MIN_MEMORY_BUDGET / 4);
        for input in [format!("\"{huge_field}\""), huge_field, many_fields] {
            let error = records(&input, &CsvOptions::default()).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        }
    }

    // Spec §10.1: the buffers of a record are reused, so the budget in use
    // does not grow with the records.
    #[test]
    fn the_budget_in_use_does_not_grow_with_the_records() {
        let mut budget = memory::budget();
        let input = "abcdefgh,ijklmnop\r\n".repeat(1000);
        let mut tokenizer = Tokenizer::new(input.as_bytes(), &CsvOptions::default()).unwrap();
        assert!(tokenizer.next_record(&mut budget).unwrap().is_some());
        let used = budget.used();
        assert!(used > 0);
        while tokenizer.next_record(&mut budget).unwrap().is_some() {}
        assert_eq!(budget.used(), used);
    }

    // Spec §9.4 Q3: an escape as the last character leaves the enclosure
    // open.
    #[test]
    fn an_escape_at_the_end_leaves_the_enclosure_open() {
        let options = CsvOptions::default().escape('\\');
        let error = records("\"a\\\"", &options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().column(), Some(0));
    }
}
