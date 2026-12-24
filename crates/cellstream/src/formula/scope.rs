//! The scope of the parameters of `LET` and `LAMBDA` (spec §9.1), one rule
//! for the parser, the emitter, the reading and the checks (#575 X1).

use super::parser::is_known_function;
use super::strip_prefix_ignore_case;

/// The prefix of a `LET` or `LAMBDA` parameter written to xlsx and ods, as
/// Excel and LibreOffice write it. Excel 16.0.20625 does not open an xlsx
/// with the `xlpm.` of [MS-XLSX] 2.2.2 `parameter-name` (spec §9.1, #790).
pub(super) const PREFIX: &str = "_xlpm.";

/// The prefix of an optional parameter where `LAMBDA` declares it; in the
/// body it takes [`PREFIX`] (spec §5.2, #616).
pub(super) const OPTIONAL_PREFIX: &str = "_xlop.";

/// The prefixes of a parameter in a file: [`PREFIX`], and `xlpm.` of the
/// grammar (spec §5.2).
const PREFIXES: [&str; 2] = [PREFIX, "xlpm."];

/// The same for [`OPTIONAL_PREFIX`].
const OPTIONAL_PREFIXES: [&str; 2] = [OPTIONAL_PREFIX, "xlop."];

/// `text` without the parameter prefix it starts with, in any case.
pub(super) fn without_prefix(text: &str) -> Option<&str> {
    strip_any(text, PREFIXES)
}

/// `text` without the optional parameter prefix it starts with, in any case.
pub(super) fn without_optional_prefix(text: &str) -> Option<&str> {
    strip_any(text, OPTIONAL_PREFIXES)
}

fn strip_any<'a>(text: &'a str, prefixes: [&str; 2]) -> Option<&'a str> {
    prefixes
        .iter()
        .find_map(|prefix| strip_prefix_ignore_case(text, prefix))
}

/// The parameters in scope, uppercase: names ignore case.
#[derive(Default)]
pub(super) struct Parameters(Vec<String>);

impl Parameters {
    /// Whether `text`, a name of the Workbook without prefix, is a parameter
    /// in scope.
    pub(super) fn has_name(&self, text: &str) -> bool {
        self.0.contains(&text.to_uppercase())
    }

    /// Whether a call of `name`, without prefix, calls a parameter in scope:
    /// a known function stays the function (#529).
    pub(super) fn has_call(&self, name: &str) -> bool {
        !is_known_function(name) && self.has_name(name)
    }
}

/// The scope of the arguments of one call: a `LET` parameter is in scope
/// after its value until the end of the call, a `LAMBDA` parameter in the
/// body.
pub(super) struct Arguments {
    kind: Kind,
    last: usize,
    /// The parameters in scope before the call.
    outside: usize,
    /// A `LET` parameter waiting for its value.
    pending: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Let,
    Lambda,
    Other,
}

impl Arguments {
    /// The scope of a call of `name`, the name the parser keeps, with
    /// `count` arguments.
    pub(super) fn new(name: &str, count: usize, parameters: &Parameters) -> Self {
        Self {
            kind: match name {
                "LET" => Kind::Let,
                "LAMBDA" => Kind::Lambda,
                _ => Kind::Other,
            },
            last: count.saturating_sub(1),
            outside: parameters.0.len(),
            pending: None,
        }
    }

    /// Whether argument `i` declares a parameter.
    pub(super) fn declares(&self, i: usize) -> bool {
        match self.kind {
            Kind::Let => i.is_multiple_of(2) && i < self.last,
            Kind::Lambda => i < self.last,
            Kind::Other => false,
        }
    }

    /// After argument `i`, which declared `declared`, without prefix, if it
    /// is a parameter.
    pub(super) fn after(&mut self, i: usize, declared: Option<&str>, parameters: &mut Parameters) {
        let declared = declared.filter(|_| self.declares(i)).map(str::to_uppercase);
        if self.kind == Kind::Let {
            self.pending = self.pending.take().or(declared);
            if i % 2 == 1 {
                parameters.0.extend(self.pending.take());
            }
        } else {
            parameters.0.extend(declared);
        }
    }

    /// At the end of the call: its parameters leave the scope.
    pub(super) fn end(self, parameters: &mut Parameters) {
        parameters.0.truncate(self.outside);
    }
}
