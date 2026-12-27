//! `cargo xtask stub --check`: compares the shape of the hand-written
//! `cellstream.stub.php` with the stub `cargo php stubs` generates from the
//! extension (§14).

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

/// Compares `stub` with what `cargo php stubs` generates from the built
/// `extension`; only on Linux, where `cargo php stubs` runs.
pub fn check_command(stub: &Path, extension: &str) -> Result<(), String> {
    let hand_written = std::fs::read_to_string(stub)
        .map_err(|e| format!("cannot read {}: {e}", stub.display()))?;
    let output = Command::new("cargo")
        .args(["php", "stubs", "--stdout", extension])
        .output()
        .map_err(|e| format!("cannot run cargo php stubs: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo php stubs failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let generated = String::from_utf8(output.stdout)
        .map_err(|e| format!("cargo php stubs printed invalid UTF-8: {e}"))?;
    let lines = differences(&hand_written, &generated)?;
    if lines.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the stub differs from the extension:\n{}",
            lines.join("\n")
        ))
    }
}

/// The declarations found in only one of the two stubs, each as one line.
pub fn differences(stub: &str, generated: &str) -> Result<Vec<String>, String> {
    let stub = shape(stub, false).map_err(|e| format!("cellstream.stub.php: {e}"))?;
    // The setters of the Binding all throw, but take `readonly` away from
    // cargo-php (§7.2).
    let mut generated = shape(generated, true).map_err(|e| format!("cargo php stubs: {e}"))?;
    // The hooks of the cargo feature test-hooks, absent from the stub (§7.3).
    generated.retain(|line| !line.contains("\\CellStream\\Internal\\"));
    let only = |label: &str, a: &BTreeSet<String>, b: &BTreeSet<String>| {
        a.difference(b)
            .map(|line| format!("only in {label}: {line}"))
            .collect::<Vec<_>>()
    };
    let mut lines = only("cellstream.stub.php", &stub, &generated);
    lines.extend(only("cargo php stubs", &generated, &stub));
    Ok(lines)
}

/// One line per declaration of a stub, with every name fully qualified and
/// what the comparison ignores (docblocks, `final`, bodies) left out.
fn shape(source: &str, readonly_properties: bool) -> Result<BTreeSet<String>, String> {
    let mut parser = Parser {
        tokens: tokens(source)?,
        pos: 0,
        namespace: String::new(),
        class: String::new(),
        lines: BTreeSet::new(),
        readonly_properties,
    };
    parser.expect("<?php")?;
    while !parser.at_end() {
        parser.item()?;
    }
    Ok(without_interface_methods(parser.lines))
}

/// `lines` without the methods a class repeats from an interface of the same
/// stub: the generated stub repeats them, the hand-written one does not.
fn without_interface_methods(mut lines: BTreeSet<String>) -> BTreeSet<String> {
    let mut repeated = BTreeSet::new();
    for header in &lines {
        let Some((class, interfaces)) = header
            .strip_prefix("class ")
            .and_then(|rest| rest.split_once(" implements "))
        else {
            continue;
        };
        let class = class.split(' ').next().unwrap_or(class);
        for interface in interfaces.split(", ") {
            let prefix = format!("public function {interface}::");
            for method in lines.iter().filter_map(|line| line.strip_prefix(&prefix)) {
                repeated.insert(format!("public function {class}::{method}"));
            }
        }
    }
    lines.retain(|line| !repeated.contains(line));
    lines
}

struct Token<'a> {
    text: &'a str,
    line: usize,
}

/// Splits a PHP stub into tokens, without comments and attributes; a string
/// literal is one token.
fn tokens(source: &str) -> Result<Vec<Token<'_>>, String> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut line = 1;
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let rest = &source[i..];
        if bytes[i] == b'\n' {
            line += 1;
            i += 1;
            continue;
        } else if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        } else if rest.starts_with("//") || (rest.starts_with('#') && !rest.starts_with("#[")) {
            i += rest.find('\n').unwrap_or(rest.len());
            continue;
        } else if rest.starts_with("/*") {
            let end = rest
                .find("*/")
                .ok_or(format!("line {line}: unterminated comment"))?;
            line += rest[..end].matches('\n').count();
            i += end + 2;
            continue;
        } else if rest.starts_with("#[") {
            let end = rest
                .find(']')
                .ok_or(format!("line {line}: unterminated attribute"))?;
            i += end + 1;
            continue;
        } else if bytes[i] == b'\'' || bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() && bytes[i] != bytes[start] {
                i += if bytes[i] == b'\\' { 2 } else { 1 };
            }
            if i >= bytes.len() {
                return Err(format!("line {line}: unterminated string"));
            }
            i += 1;
        } else if rest.starts_with("<?php") {
            i += 5;
        } else if rest.starts_with("...") {
            i += 3;
        } else if rest.starts_with("::") {
            i += 2;
        } else if is_name(bytes[i]) || bytes[i] == b'$' {
            i += 1;
            while i < bytes.len() && is_name(bytes[i]) {
                i += 1;
            }
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
        }
        tokens.push(Token {
            text: &source[start..i],
            line,
        });
    }
    Ok(tokens)
}

fn is_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'\\' || byte >= 0x80
}

/// The types PHP does not resolve against the namespace.
const BUILTIN_TYPES: [&str; 17] = [
    "array",
    "bool",
    "callable",
    "false",
    "float",
    "int",
    "iterable",
    "mixed",
    "never",
    "null",
    "object",
    "reference",
    "resource",
    "static",
    "string",
    "true",
    "void",
];

struct Parser<'a> {
    tokens: Vec<Token<'a>>,
    pos: usize,
    namespace: String,
    /// The class being parsed, fully qualified: what `self` means.
    class: String,
    lines: BTreeSet<String>,
    /// Every instance property counts as `readonly`.
    readonly_properties: bool,
}

impl<'a> Parser<'a> {
    fn at_end(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    fn peek(&self) -> &'a str {
        self.tokens.get(self.pos).map_or("", |t| t.text)
    }

    fn next(&mut self) -> Result<&'a str, String> {
        let token = self.tokens.get(self.pos).ok_or("unexpected end of file")?;
        self.pos += 1;
        Ok(token.text)
    }

    fn error(&self, message: &str) -> String {
        let line = self
            .tokens
            .get(self.pos)
            .or(self.tokens.last())
            .map_or(0, |t| t.line);
        format!("line {line}: {message}, found `{}`", self.peek())
    }

    fn eat(&mut self, text: &str) -> bool {
        let found = self.peek() == text;
        if found {
            self.pos += 1;
        }
        found
    }

    fn expect(&mut self, text: &str) -> Result<(), String> {
        if self.eat(text) {
            Ok(())
        } else {
            Err(self.error(&format!("expected `{text}`")))
        }
    }

    fn name(&mut self) -> Result<&'a str, String> {
        let text = self.peek();
        if text.bytes().next().is_some_and(is_name) {
            self.pos += 1;
            Ok(text)
        } else {
            Err(self.error("expected a name"))
        }
    }

    /// A name declared in the current namespace, fully qualified.
    fn declared(&self, name: &str) -> String {
        if self.namespace.is_empty() {
            format!("\\{name}")
        } else {
            format!("\\{}\\{name}", self.namespace)
        }
    }

    /// A name used as a type or in a constant expression, fully qualified.
    fn resolve(&self, name: &str) -> String {
        let lower = name.to_ascii_lowercase();
        if name.starts_with('\\') {
            name.to_owned()
        } else if BUILTIN_TYPES.contains(&lower.as_str()) {
            lower
        } else if lower == "self" {
            self.class.clone()
        } else {
            self.declared(name)
        }
    }

    fn item(&mut self) -> Result<(), String> {
        match self.next()? {
            "namespace" => {
                self.namespace = if matches!(self.peek(), ";" | "{") {
                    String::new()
                } else {
                    self.name()?.to_owned()
                };
                if self.eat("{") {
                    while !self.eat("}") {
                        self.item()?;
                    }
                } else {
                    self.expect(";")?;
                }
                Ok(())
            }
            "function" => {
                let signature = self.function()?;
                self.lines.insert(format!("function {signature}"));
                Ok(())
            }
            // The generated stub has neither `final` nor `readonly` classes.
            "final" | "abstract" | "readonly" => self.item(),
            kind @ ("class" | "interface" | "enum") => self.class(kind),
            _ => {
                self.pos -= 1;
                Err(self.error("expected a declaration"))
            }
        }
    }

    /// A class, an interface or an enum: one line for the header, one for
    /// each member.
    fn class(&mut self, kind: &str) -> Result<(), String> {
        let name = self.name()?;
        self.class = self.declared(name);
        let mut header = format!("{kind} {}", self.class);
        if self.eat(":") {
            header.push_str(": ");
            header.push_str(&self.type_()?);
        }
        for keyword in ["extends", "implements"] {
            if self.eat(keyword) {
                let mut names = BTreeSet::new();
                loop {
                    let name = self.name()?;
                    names.insert(self.resolve(name));
                    if !self.eat(",") {
                        break;
                    }
                }
                let names = names.into_iter().collect::<Vec<_>>().join(", ");
                header = format!("{header} {keyword} {names}");
            }
        }
        self.lines.insert(header);
        self.expect("{")?;
        while !self.eat("}") {
            self.member()?;
        }
        Ok(())
    }

    /// An enum case, a method or a property.
    fn member(&mut self) -> Result<(), String> {
        if self.eat("case") {
            let name = self.name()?;
            let mut case = format!("case {}::{name}", self.class);
            if self.eat("=") {
                case.push_str(" = ");
                case.push_str(&self.constant_expression()?);
            }
            self.lines.insert(case);
            return self.expect(";");
        }
        let modifiers = self.modifiers();
        if self.eat("function") {
            let name = self.name()?;
            let signature = self.signature()?;
            self.body()?;
            let line = format!("{modifiers}function {}::{name}{signature}", self.class);
            self.lines.insert(line);
            return Ok(());
        }
        let mut property = modifiers;
        if self.readonly_properties
            && !property.contains("static ")
            && !property.contains("readonly ")
        {
            property.push_str("readonly ");
        }
        if !self.peek().starts_with('$') {
            property.push_str(&self.type_()?);
            property.push(' ');
        }
        let variable = self.next()?;
        if !variable.starts_with('$') {
            self.pos -= 1;
            return Err(self.error("expected a method or a property"));
        }
        let readonly = property.contains("readonly ");
        property = format!("{property}{}::{variable}", self.class);
        if self.eat("=") {
            let default = self.constant_expression()?;
            // PHP rejects a default on a readonly property, but cargo-php
            // gives one to a nullable property.
            if !readonly {
                property.push_str(" = ");
                property.push_str(&default);
            }
        }
        self.lines.insert(property);
        self.expect(";")
    }

    /// The modifiers of a member as `public static readonly `, in this
    /// order; `public` when none is written, `final` and `abstract` left out.
    fn modifiers(&mut self) -> String {
        let (mut visibility, mut static_, mut readonly) = ("public", "", "");
        loop {
            match self.peek() {
                v @ ("public" | "protected" | "private") => visibility = v,
                "static" => static_ = "static ",
                "readonly" => readonly = "readonly ",
                "final" | "abstract" => {}
                _ => return format!("{visibility} {static_}{readonly}"),
            }
            self.pos += 1;
        }
    }

    /// `name(parameters): type` and the body, as `\namespace\name(…): type`.
    fn function(&mut self) -> Result<String, String> {
        let name = self.name()?;
        let name = self.declared(name);
        let signature = self.signature()?;
        self.body()?;
        Ok(format!("{name}{signature}"))
    }

    /// The parameters and the return type.
    fn signature(&mut self) -> Result<String, String> {
        self.expect("(")?;
        let mut parameters = Vec::new();
        while !self.eat(")") {
            parameters.push(self.parameter()?);
            if !self.eat(",") && self.peek() != ")" {
                return Err(self.error("expected `,` or `)`"));
            }
        }
        let mut signature = format!("({})", parameters.join(", "));
        if self.eat(":") {
            signature.push_str(": ");
            signature.push_str(&self.type_()?);
        }
        Ok(signature)
    }

    /// A parameter; a promoted one also adds its property, as the generated
    /// stub declares it.
    fn parameter(&mut self) -> Result<String, String> {
        let promoted = matches!(self.peek(), "public" | "protected" | "private" | "readonly");
        let modifiers = self.modifiers();
        let mut parameter = String::new();
        if !self.peek().starts_with('$') && self.peek() != "..." {
            parameter.push_str(&self.type_()?);
            parameter.push(' ');
        }
        if promoted {
            let variable = self.peek();
            let property = format!("{modifiers}{parameter}{}::{variable}", self.class);
            self.lines.insert(property);
        }
        if self.eat("...") {
            parameter.push_str("...");
        }
        let variable = self.next()?;
        if !variable.starts_with('$') {
            self.pos -= 1;
            return Err(self.error("expected a parameter"));
        }
        parameter.push_str(variable);
        if self.eat("=") {
            parameter.push_str(" = ");
            parameter.push_str(&self.constant_expression()?);
        } else if parameter.starts_with('?') {
            // cargo-php gives the default null to every nullable parameter,
            // also a required one: PHPUnit checks which are (ExportTest).
            parameter.push_str(" = null");
        }
        Ok(parameter)
    }

    /// A type with every class fully qualified; `?T` and `T|null` both
    /// become `?T`, the members of a longer union are sorted.
    fn type_(&mut self) -> Result<String, String> {
        let mut members = BTreeSet::new();
        if self.eat("?") {
            members.insert("null".to_owned());
        }
        loop {
            let name = self.name()?;
            members.insert(self.resolve(name));
            if !self.eat("|") {
                break;
            }
        }
        Ok(match (members.len(), members.take("null")) {
            (2, Some(_)) => format!("?{}", members.pop_first().unwrap_or_default()),
            (_, null) => members
                .into_iter()
                .chain(null)
                .collect::<Vec<_>>()
                .join("|"),
        })
    }

    /// A default value up to the next `,`, `)` or `;` outside brackets,
    /// without spaces, with the class before `::` fully qualified.
    fn constant_expression(&mut self) -> Result<String, String> {
        let mut text = String::new();
        let mut depth = 0_usize;
        loop {
            match self.peek() {
                "," | ")" | ";" if depth == 0 => return Ok(text),
                "" => return Err(self.error("unterminated default value")),
                "(" | "[" => depth += 1,
                ")" | "]" => {
                    depth = depth
                        .checked_sub(1)
                        .ok_or_else(|| self.error("unbalanced default value"))?;
                }
                _ => {}
            }
            let token = self.next()?;
            if self.peek() == "::" {
                text.push_str(&self.resolve(token));
            } else {
                text.push_str(token);
            }
        }
    }

    /// `{}` or, for an abstract method, `;`.
    fn body(&mut self) -> Result<(), String> {
        if self.eat(";") {
            return Ok(());
        }
        self.expect("{")?;
        self.expect("}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: &str = "<?php\n\n// Stubs for cellstream\n\n";

    #[test]
    fn a_function_missing_from_the_extension_is_a_difference() {
        let stub =
            "<?php\n\nnamespace CellStream;\n\n/** Bytes. */\nfunction memory_usage(): int {}\n";
        assert_eq!(
            differences(stub, EMPTY),
            Ok(vec![
                "only in cellstream.stub.php: function \\CellStream\\memory_usage(): int"
                    .to_owned()
            ])
        );
    }

    #[test]
    fn the_same_function_in_both_styles_has_no_differences() {
        let stub = "<?php\n\nnamespace CellStream;\n\n\
            /** @param non-empty-string $path */\n\
            function open(string $path, Format|null $format = null,\n    \
            StyleFidelity $fidelity = StyleFidelity::Approximate): int {}\n";
        let generated = "<?php\n\n// Stubs for cellstream\n\nnamespace CellStream {\n    \
            /**\n     * @param string $path\n     * @return int\n     */\n    \
            function open(string $path, ?\\CellStream\\Format $format = null, \
            \\CellStream\\StyleFidelity $fidelity = \\CellStream\\StyleFidelity::Approximate): int {}\n}\n";
        assert_eq!(differences(stub, generated), Ok(vec![]));
    }

    #[test]
    fn a_class_compares_methods_and_properties_without_final_and_generics() {
        let stub = "<?php\n\nnamespace CellStream;\n\n\
            final class Sheet implements \\Countable\n{\n    \
            public readonly string $name;\n\n    \
            /** @return \\Iterator<int, list<mixed>> */\n    \
            public function rows(bool $skipEmptyRows = true): \\Iterator {}\n\n    \
            public static function first(): self {}\n}\n";
        let generated = "<?php\n\n// Stubs for cellstream\n\nnamespace CellStream {\n    \
            class Sheet implements \\Countable {\n        \
            public readonly string $name;\n\n        \
            public static function first(): \\CellStream\\Sheet {}\n\n        \
            public function rows(bool $skipEmptyRows = false): \\Iterator {}\n    }\n}\n";
        assert_eq!(
            differences(stub, generated),
            Ok(vec![
                "only in cellstream.stub.php: public function \\CellStream\\Sheet::rows(bool $skipEmptyRows = true): \\Iterator".to_owned(),
                "only in cargo php stubs: public function \\CellStream\\Sheet::rows(bool $skipEmptyRows = false): \\Iterator".to_owned(),
            ])
        );
    }

    #[test]
    fn a_promoted_parameter_is_also_a_property() {
        let stub = "<?php\n\nnamespace CellStream;\n\n\
            final class Border\n{\n    \
            public function __construct(\n        \
            public readonly BorderStyle $style,\n        \
            public readonly ?string $color = null,\n    ) {}\n}\n";
        // cargo-php gives a nullable property with only a getter the default
        // null, which PHP rejects on a readonly property.
        let generated = "<?php\n\nnamespace CellStream {\n    class Border {\n        \
            public readonly ?string $color = null;\n\n        \
            public readonly \\CellStream\\BorderStyle $style;\n\n        \
            public function __construct(\\CellStream\\BorderStyle $style, ?string $color = null) {}\n    }\n}\n";
        assert_eq!(differences(stub, generated), Ok(vec![]));
    }

    #[test]
    fn every_generated_instance_property_is_readonly() {
        let stub = "<?php\n\nnamespace CellStream;\n\n\
            final class Font\n{\n    \
            public function __construct(public readonly ?string $name = null) {}\n\n    \
            public static string $version;\n}\n";
        // A setter that throws takes `readonly` away from cargo-php (§7.2).
        let generated = "<?php\n\nnamespace CellStream {\n    class Font {\n        \
            public ?string $name = null;\n\n        \
            public static string $version;\n\n        \
            public function __construct(?string $name = null) {}\n    }\n}\n";
        assert_eq!(differences(stub, generated), Ok(vec![]));
    }

    #[test]
    fn a_required_nullable_parameter_has_a_default_in_the_generated_stub() {
        let stub = "<?php\n\nnamespace CellStream;\n\n\
            function export(?int $headerRow, int $sheet): void {}\n";
        let generated = "<?php\n\nnamespace CellStream {\n    \
            function export(?int $headerRow = null, int $sheet): void {}\n}\n";
        assert_eq!(differences(stub, generated), Ok(vec![]));
    }

    #[test]
    fn a_closing_bracket_without_its_opening_one_is_a_line_error() {
        let stub = "<?php\n\nnamespace CellStream;\n\nfunction f(array $a = ]): int {}\n";
        assert_eq!(
            differences(stub, EMPTY),
            Err("cellstream.stub.php: line 5: unbalanced default value, found `]`".to_owned())
        );
    }

    #[test]
    fn the_test_hooks_are_not_in_the_stub() {
        let generated = "<?php\n\nnamespace CellStream\\Internal {\n    \
            function panic(): void {}\n}\n";
        assert_eq!(differences(EMPTY, generated), Ok(vec![]));
    }

    #[test]
    fn a_class_need_not_repeat_the_methods_of_its_interfaces() {
        let stub = "<?php\n\nnamespace CellStream;\n\n\
            interface Exception extends \\Throwable\n{\n    \
            public function getRow(): ?int;\n}\n\n\
            final class IoFailure extends \\RuntimeException implements Exception\n{\n}\n";
        let generated = "<?php\n\nnamespace CellStream {\n    \
            interface Exception extends \\Throwable {\n        \
            public function getRow(): ?int;\n    }\n\n    \
            class IoFailure extends \\RuntimeException implements \\CellStream\\Exception {\n        \
            public function getRow(): ?int {}\n    }\n}\n";
        assert_eq!(differences(stub, generated), Ok(vec![]));
    }

    #[test]
    fn enums_and_interfaces_compare_cases_and_parents() {
        let stub = "<?php\n\nnamespace CellStream;\n\n\
            enum Format: string\n{\n    case Csv = 'csv';\n    case Xls = 'xls';\n}\n\n\
            interface Exception extends \\Throwable\n{\n    \
            public function getRow(): ?int;\n}\n";
        let generated = "<?php\n\nnamespace CellStream {\n    \
            enum Format: string {\n      case Csv = 'csv';\n      case Xls = 'XLS';\n    }\n\n    \
            interface Exception extends \\Throwable {\n        \
            public function getRow(): ?int;\n    }\n}\n";
        assert_eq!(
            differences(stub, generated),
            Ok(vec![
                "only in cellstream.stub.php: case \\CellStream\\Format::Xls = 'xls'".to_owned(),
                "only in cargo php stubs: case \\CellStream\\Format::Xls = 'XLS'".to_owned(),
            ])
        );
    }
}
