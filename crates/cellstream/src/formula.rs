//! Formulas: the format-neutral AST (ADR 0004), the parser of the Canonical
//! Formula Syntax and its emitter (spec §4.4, §5.2).

mod ast;
mod emit;
mod functions;
mod parser;
#[cfg(test)]
mod tests;

/// The prefix a file gives a future function ([MS-XLSX] 2.2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Prefix {
    /// No prefix: the function is in the file as named.
    None,
    /// `_xlfn.`
    Xlfn,
    /// `_xlfn._xlws.`
    XlfnXlws,
}

/// The entry of the future function table for `upper`, an uppercase name
/// without prefix.
fn future_function(upper: &str) -> Option<&'static (&'static str, Prefix)> {
    functions::FUTURE
        .binary_search_by(|(name, _)| (*name).cmp(upper))
        .ok()
        .and_then(|index| functions::FUTURE.get(index))
}
