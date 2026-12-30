//! OpenFormula (ODF 1.4 Part 4 §5) rewritten as the text of an xlsx `<f>`
//! (spec §9.3), which the parser of the Canonical Formula Syntax then reads.

/// The text of an xlsx `<f>` for `text`, an OpenFormula expression without
/// its `=`; `None` for what has no counterpart in Excel.
pub(super) fn to_xlsx(text: &str) -> Option<String> {
    let mut translator = Translator {
        rest: text,
        out: String::with_capacity(text.len()),
        // The whole Formula is like parentheses: a union there needs none,
        // a `;` has no meaning.
        frames: vec![Frame {
            kind: FrameKind::Group,
            ..Frame::arguments(0)
        }],
        previous: Previous::Other,
    };
    while let Some(c) = translator.rest.chars().next() {
        translator.previous = translator.token(c)?;
    }
    (translator.frames.len() == 1).then_some(translator.out)
}

struct Translator<'a> {
    /// The OpenFormula still to read.
    rest: &'a str,
    out: String,
    /// The open parentheses and braces, the whole Formula first.
    frames: Vec<Frame>,
    /// What the last token was, whitespace aside.
    previous: Previous,
}

/// A part of the Formula between parentheses or braces.
#[derive(Clone, Copy)]
struct Frame {
    kind: FrameKind,
    /// Where the current argument starts in the output.
    start: usize,
    /// Whether the current argument has a `~`.
    union: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    /// The arguments of a call, or the whole Formula: a `,` separates them.
    Arguments,
    /// Parentheses around an expression.
    Group,
    /// An inline array.
    Array,
}

impl Frame {
    fn arguments(start: usize) -> Self {
        Self {
            kind: FrameKind::Arguments,
            start,
            union: false,
        }
    }
}

/// The last token read.
enum Previous {
    /// A reference, with its Sheets.
    Reference(SheetNames),
    /// `:` after a reference, with the Sheets of that reference.
    Range(SheetNames),
    /// A name or a function name.
    Name,
    Other,
}

/// The Sheet of a reference, and the last Sheet of a 3D reference.
type SheetNames = Option<(String, Option<String>)>;

impl Translator<'_> {
    /// Translates the token that starts with `c`, and tells what it was.
    fn token(&mut self, c: char) -> Option<Previous> {
        match c {
            ' ' | '\t' | '\n' | '\r' => {
                // Part 4 §5.14 whitespace in the only forms of an xlsx `<f>`,
                // spaces and CR LF.
                if c == '\r' || c == '\n' {
                    self.out.push_str("\r\n");
                    self.skip(if self.rest.starts_with("\r\n") { 2 } else { 1 });
                } else {
                    self.out.push(' ');
                    self.skip(1);
                }
                return Some(
                    match std::mem::replace(&mut self.previous, Previous::Other) {
                        // Part 4 §5.14: no whitespace between a function name
                        // and its `(`.
                        Previous::Name => Previous::Other,
                        previous => previous,
                    },
                );
            }
            '[' => return self.reference(),
            ':' => {
                self.copy(1);
                return Some(
                    match std::mem::replace(&mut self.previous, Previous::Other) {
                        Previous::Reference(sheets) => Previous::Range(sheets),
                        _ => Previous::Other,
                    },
                );
            }
            '(' | ')' | '{' | '}' => self.bracket(c)?,
            ';' | '|' | '~' => self.separator(c)?,
            '!' => {
                self.out.push(' ');
                self.skip(1);
            }
            '"' => {
                let end = string_end(self.rest)?;
                // A LF in a string is the CR LF of the grammar, as in xlsx
                // (spec §9.1, §9.3).
                let (string, rest) = self.rest.split_at(end);
                let mut after_cr = false;
                for c in string.chars() {
                    if c == '\n' && !after_cr {
                        self.out.push('\r');
                    }
                    self.out.push(c);
                    after_cr = c == '\r';
                }
                self.rest = rest;
            }
            '#' => {
                let end = error_end(self.rest);
                // Glued to a following name, `#GETTING_DATA` would come back.
                if self.rest.get(end..)?.starts_with('_') {
                    return None;
                }
                self.copy(end);
            }
            '+' | '-' | '*' | '/' | '^' | '&' | '=' | '<' | '>' | '%' => self.copy(1),
            c if c.is_ascii_digit() || c == '.' => {
                let end = number_end(self.rest);
                if c == '.' {
                    self.out.push('0');
                }
                self.copy(end);
            }
            '$' => self.name()?,
            '\'' => {
                // A name local to a Sheet (Part 4 §5.11); a quoted label or
                // a Source has no counterpart.
                let end = quoted_end(self.rest, '\'')?;
                let sheet = self.rest.get(1..end - 1)?.replace("''", "'");
                self.skip(end);
                self.rest = self.rest.strip_prefix('.')?;
                sheet_prefix(&mut self.out, &sheet, None);
                self.name()?;
            }
            c if c.is_alphabetic() || c == '_' => {
                let end = identifier_end(self.rest);
                let word = self.rest.get(..end)?;
                if !self.rest.get(end..)?.starts_with('(') {
                    self.copy(end);
                    return Some(Previous::Name);
                }
                self.skip(end);
                self.out.push_str(&super::excel_function_name(word));
                return Some(Previous::Name);
            }
            _ => return None,
        }
        Some(Previous::Other)
    }

    /// A reference between brackets (Part 4 §5.8).
    fn reference(&mut self) -> Option<Previous> {
        let end = bracket_end(self.rest)?;
        let reference = reference(self.rest.get(1..end - 1)?)?;
        self.skip(end);
        match std::mem::replace(&mut self.previous, Previous::Other) {
            // `:` between two references: Excel has it only on one Sheet,
            // which the second reference does not repeat.
            Previous::Range(sheets) if sheets != reference.sheets => return None,
            Previous::Range(_) => {}
            _ => {
                if let Some((first, last)) = &reference.sheets {
                    sheet_prefix(&mut self.out, first, last.as_deref());
                }
            }
        }
        self.out.push_str(&reference.area);
        Some(Previous::Reference(reference.sheets))
    }

    /// `(`, `)`, `{` or `}`: a call, parentheses around an expression, an
    /// inline array.
    fn bracket(&mut self, c: char) -> Option<()> {
        let kind = match c {
            '(' if matches!(self.previous, Previous::Name) => FrameKind::Arguments,
            // Right after an operand xlsx has an immediate call, which
            // OpenFormula has not (spec §5.2, #203): `$$'x'(1)` is no call
            // of a function `x`.
            '(' if self.out.ends_with(|c| !" \n(,:+-*/^&=<>".contains(c)) => return None,
            '(' => FrameKind::Group,
            '{' => FrameKind::Array,
            _ => {
                let frame = self.frames.pop().filter(|_| !self.frames.is_empty())?;
                if (frame.kind == FrameKind::Array) != (c == '}') {
                    return None;
                }
                self.close_argument(frame);
                self.copy(1);
                return Some(());
            }
        };
        self.copy(1);
        self.frames.push(Frame {
            kind,
            ..Frame::arguments(self.out.len())
        });
        Some(())
    }

    /// `;` between arguments or array columns, `|` between array rows, `~`
    /// between the references of a union (Part 4 §5.5, §5.6, §5.13).
    fn separator(&mut self, c: char) -> Option<()> {
        let parentheses = self.frames.len() > 1;
        let frame = self.frames.last_mut()?;
        let text = match (c, frame.kind) {
            (';', FrameKind::Arguments) => {
                let ended = *frame;
                self.close_argument(ended);
                self.out.push(',');
                let start = self.out.len();
                *self.frames.last_mut()? = Frame::arguments(start);
                self.skip(1);
                return Some(());
            }
            (';', FrameKind::Array) | ('~', FrameKind::Group) => ',',
            // LibreOffice writes a union with a function it does not know
            // with `;` (spec §9.3, #799).
            (';', FrameKind::Group) if parentheses => ',',
            ('|', FrameKind::Array) => ';',
            ('~', FrameKind::Arguments) => {
                frame.union = true;
                ','
            }
            _ => return None,
        };
        self.out.push(text);
        self.skip(1);
        Some(())
    }

    /// Ends the current argument of `frame`: a union in it goes between
    /// parentheses, where Excel would read its `,` as a separator.
    fn close_argument(&mut self, frame: Frame) {
        if frame.union && frame.kind == FrameKind::Arguments {
            self.out.insert(frame.start, '(');
            self.out.push(')');
        }
    }

    /// A name (Part 4 §5.11): an identifier, or `$$` before an identifier
    /// or a name between apostrophes.
    fn name(&mut self) -> Option<()> {
        let Some(rest) = self.rest.strip_prefix("$$") else {
            let end = identifier_end(self.rest);
            (end > 0).then(|| self.copy(end))?;
            return Some(());
        };
        self.rest = rest;
        if self.rest.starts_with('\'') {
            let end = quoted_end(self.rest, '\'')?;
            let name = self.rest.get(1..end - 1)?;
            // Bare, any other text would read as something else (`a b` as an
            // intersection, `A1` as a cell).
            super::is_name(name).then(|| self.out.push_str(name))?;
            self.skip(end);
        } else {
            let end = identifier_end(self.rest);
            (end > 0).then(|| self.copy(end))?;
        }
        Some(())
    }

    /// Copies the next `len` bytes.
    fn copy(&mut self, len: usize) {
        let (head, tail) = self.rest.split_at(len);
        self.out.push_str(head);
        self.rest = tail;
    }

    /// Skips the next `len` bytes.
    fn skip(&mut self, len: usize) {
        self.rest = self.rest.get(len..).unwrap_or_default();
    }
}

/// The length of the identifier or function name at the start of `text`:
/// letters, digits, `_` and `.` (Part 4 §5.6, §5.11).
pub(super) fn identifier_end(text: &str) -> usize {
    text.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
        .unwrap_or(text.len())
}

/// The length of the error constant at the start of `text` (Part 4 §5.12):
/// `#`, letters and digits, then `!` or `?`, or `/` and a letter, or `/`, a
/// digit and `!` or `?`, if there is one.
fn error_end(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mark = |at: usize| bytes.get(at).is_some_and(|b| *b == b'!' || *b == b'?');
    let mut i = 1;
    while bytes.get(i).is_some_and(u8::is_ascii_alphanumeric) {
        i += 1;
    }
    if mark(i) {
        return i + 1;
    }
    if bytes.get(i) == Some(&b'/') {
        if bytes.get(i + 1).is_some_and(u8::is_ascii_alphabetic) {
            return i + 2;
        }
        if bytes.get(i + 1).is_some_and(u8::is_ascii_digit) && mark(i + 2) {
            return i + 3;
        }
    }
    i
}

/// The length of the string constant at the start of `text`, quotes
/// included (Part 4 §5.4).
fn string_end(text: &str) -> Option<usize> {
    quoted_end(text, '"')
}

/// The length of the text between `quote`s at the start of `text`, where a
/// doubled `quote` is one character.
pub(super) fn quoted_end(text: &str, quote: char) -> Option<usize> {
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((i, c)) = chars.next() {
        if c == quote {
            if chars.peek().is_some_and(|&(_, next)| next == quote) {
                chars.next();
            } else {
                return Some(i + 1);
            }
        }
    }
    None
}

/// The length of the reference at the start of `text`, brackets included;
/// a `]` between apostrophes is part of a Sheet name.
pub(super) fn bracket_end(text: &str) -> Option<usize> {
    let mut i = 1;
    while let Some(c) = text.get(i..)?.chars().next() {
        match c {
            ']' => return Some(i + 1),
            '\'' => i += quoted_end(text.get(i..)?, '\'')?,
            _ => i += c.len_utf8(),
        }
    }
    None
}

/// The length of the number at the start of `text` (Part 4 §5.3).
fn number_end(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut i = 0;
    while bytes
        .get(i)
        .is_some_and(|b| b.is_ascii_digit() || *b == b'.')
    {
        i += 1;
    }
    if bytes.get(i).is_some_and(|b| b.eq_ignore_ascii_case(&b'e')) {
        let mut j = i + 1;
        if bytes.get(j).is_some_and(|b| *b == b'+' || *b == b'-') {
            j += 1;
        }
        if bytes.get(j).is_some_and(u8::is_ascii_digit) {
            i = j;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
        }
    }
    i
}

/// The xlsx text of `inner`, a reference without its brackets (Part 4
/// §5.8).
fn reference(inner: &str) -> Option<TranslatedReference> {
    if inner == REF_ERROR {
        return Some(TranslatedReference {
            sheets: None,
            area: REF_ERROR.to_owned(),
        });
    }
    let (first, last) = match split_range(inner)? {
        (first, None) => (reference_part(first)?, None),
        (first, Some(last)) => (reference_part(first)?, Some(reference_part(last)?)),
    };
    // Part 4 §5.8: the second part inherits the Sheet of the first; two
    // different Sheets are a 3D reference.
    let sheets = match (first.0, last.as_ref().map(|(sheet, _)| sheet)) {
        (sheet, None | Some(None)) => sheet.map(|sheet| (sheet, None)),
        (Some(one), Some(Some(other))) if one == *other => Some((one, None)),
        (Some(one), Some(Some(other))) => Some((one, Some(other.clone()))),
        (None, Some(Some(_))) => return None,
    };
    let mut area = first.1.to_owned();
    // A 3D reference to one Cell repeats it, as cellstream and Excel write it;
    // one whole column or row keeps both ends (`A:A`, `3:3`).
    let three_d = matches!(sheets, Some((_, Some(_))));
    let cell = |address: &str| {
        address.contains(|c: char| c.is_ascii_alphabetic())
            && address.contains(|c: char| c.is_ascii_digit())
    };
    let one_cell = |address: &str| three_d && address == first.1 && cell(address);
    if let Some((_, address)) = last.filter(|(_, address)| !one_cell(address)) {
        area.push(':');
        area.push_str(address);
    }
    Some(TranslatedReference { sheets, area })
}

/// `#REF!`, a reference that no longer points anywhere (Part 4 §5.8).
const REF_ERROR: &str = "#REF!";

/// A reference read from OpenFormula, translated to xlsx.
struct TranslatedReference {
    sheets: SheetNames,
    /// The address in xlsx: `A1`, `A1:B2`, `A:B`, `#REF!`.
    area: String,
}

/// `inner` split at its `:`, outside apostrophes; `None` for more than one.
pub(super) fn split_range(inner: &str) -> Option<(&str, Option<&str>)> {
    let mut colon = None;
    let mut i = 0;
    while let Some(c) = inner.get(i..)?.chars().next() {
        match c {
            ':' if colon.is_some() => return None,
            ':' => {
                colon = Some(i);
                i += 1;
            }
            '\'' => i += quoted_end(inner.get(i..)?, '\'')?,
            _ => i += c.len_utf8(),
        }
    }
    Some(match colon {
        Some(i) => (inner.get(..i)?, Some(inner.get(i + 1..)?)),
        None => (inner, None),
    })
}

/// The Sheet and the address of one side of a reference: `.A1`, `$S.A1`,
/// `'My Sheet'.A1`.
fn reference_part(part: &str) -> Option<(Option<String>, &str)> {
    let (sheet, address) = if let Some(address) = part.strip_prefix('.') {
        (None, address)
    } else {
        let part = part.strip_prefix('$').unwrap_or(part);
        if part.starts_with('\'') {
            let end = quoted_end(part, '\'')?;
            let name = part.get(1..end - 1)?.replace("''", "'");
            (Some(name), part.get(end..)?.strip_prefix('.')?)
        } else {
            let (name, address) = part.split_once('.')?;
            if name.contains([' ', '#', '$', '\'']) {
                return None;
            }
            (Some(name.to_owned()), address)
        }
    };
    let valid = address == REF_ERROR
        || !address.is_empty()
            && address
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '$');
    valid.then_some((sheet, address))
}

/// `Sheet!` or `'first:last'!`, with the apostrophes the Canonical Formula
/// Syntax needs.
fn sheet_prefix(out: &mut String, first: &str, last: Option<&str>) {
    let quoted = super::needs_quotes(first, last);
    if quoted {
        out.push('\'');
    }
    for (i, name) in std::iter::once(first).chain(last).enumerate() {
        if i > 0 {
            out.push(':');
        }
        if quoted {
            out.push_str(&name.replace('\'', "''"));
        } else {
            out.push_str(name);
        }
    }
    if quoted {
        out.push('\'');
    }
    out.push('!');
}
