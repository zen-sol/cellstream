//! The value objects of the PHP API (§7): pure data, the constructor does not
//! validate (Q7), and a `readonly` property is a property with only a getter
//! (Q14).

// On the module: the lint fires in the code `#[php_impl]` generates beside
// the impl block, for `lastModifiedBy` of `DocumentProperties::__construct`.
#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]

use cellstream::LineEnding;
use ext_php_rs::class::RegisteredClass;
use ext_php_rs::convert::{FromZval, IntoZval, StubLiteral};
use ext_php_rs::flags::{ClassFlags, DataType};
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ZendObject, Zval};
use ext_php_rs::zend::ClassEntry;
use std::marker::PhantomData;

use crate::coerce::Coerced;
use crate::dates::Date;
use crate::exception::{self, value_error};
use crate::style::Style;

/// Adds the classes of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module
        .class::<Cell>()
        .class::<ErrorValue>()
        .class::<DocumentProperties>()
        .class::<CsvOptions>()
}

/// A Cell with its Value, its Formula and its Style.
#[php_class]
#[php(name = "CellStream\\Cell")]
#[php(flags = ClassFlags::Final)]
pub struct Cell {
    value: Zval,
    formula: Option<Bytes>,
    /// `true` with `formula` `None` for a Formula that cannot be translated.
    has_formula: bool,
    style: Option<Object<Style>>,
}

impl Cell {
    /// A Cell read from a Workbook, whose Formula may have no text.
    pub fn read(value: Zval, formula: Option<String>, has_formula: bool) -> Self {
        Self {
            value,
            formula: formula.map(|formula| Bytes(formula.into_bytes())),
            has_formula,
            style: None,
        }
    }

    /// The value, the Formula and the Style to write; a Formula without
    /// text, read and written back, leaves only the value.
    pub fn written(&self) -> (&Zval, Option<&Bytes>, Option<&Object<Style>>) {
        (&self.value, self.formula.as_ref(), self.style.as_ref())
    }

    /// Gives a Cell read its Style.
    pub fn set_style(&mut self, style: Object<Style>) {
        self.style = Some(style);
    }
}

#[php_impl]
impl Cell {
    #[php(optional = value)]
    fn __construct(
        value: Option<&Zval>,
        formula: Coerced<Option<Bytes>>,
        style: Option<Object<Style>>,
    ) -> Self {
        let Coerced(formula) = formula;
        Self {
            value: value.map_or_else(Zval::null, Zval::shallow_clone),
            has_formula: formula.is_some(),
            formula,
            style,
        }
    }

    #[php(getter)]
    fn get_value(&self) -> Zval {
        self.value.shallow_clone()
    }

    /// In Canonical Formula Syntax, with its `=`.
    #[php(getter)]
    fn get_formula(&self) -> Option<Bytes> {
        self.formula.clone()
    }

    #[php(getter)]
    fn get_has_formula(&self) -> bool {
        self.has_formula
    }

    #[php(getter)]
    fn get_style(&self) -> Option<Object<Style>> {
        self.style.clone()
    }
}

/// An error value of a Cell, such as `#DIV/0!`.
#[php_class]
#[php(name = "CellStream\\ErrorValue")]
#[php(flags = ClassFlags::Final)]
pub struct ErrorValue {
    code: Bytes,
}

#[php_impl]
impl ErrorValue {
    fn __construct(code: Coerced<Bytes>) -> Self {
        Self { code: code.0 }
    }

    /// The code, such as `#N/A`.
    #[php(getter)]
    fn get_code(&self) -> Bytes {
        self.code.clone()
    }
}

impl From<&cellstream::ErrorValue> for ErrorValue {
    fn from(error: &cellstream::ErrorValue) -> Self {
        Self {
            code: error.code().into(),
        }
    }
}

impl ErrorValue {
    /// The Error Value for the Core.
    ///
    /// # Errors
    ///
    /// `InvalidValue` for a code that is not UTF-8 (§7.1).
    pub fn write(&self) -> PhpResult<cellstream::ErrorValue> {
        utf8(&self.code.0, "ErrorValue::$code").map(cellstream::ErrorValue::from_code)
    }
}

/// `bytes` as text, or the `InvalidValue` of `what` that is not UTF-8
/// (§7.1, user decision).
///
/// # Errors
///
/// `InvalidValue` when `bytes` is not UTF-8.
pub fn utf8<'a>(bytes: &'a [u8], what: &str) -> PhpResult<&'a str> {
    std::str::from_utf8(bytes)
        .map_err(|_| exception::invalid_value(&format!("{what} is not UTF-8")))
}

/// The object of `value` if it is a `class`, a class or interface of PHP.
pub fn instance_of<'a>(value: &'a Zval, class: &str) -> Option<&'a ZendObject> {
    let class = ClassEntry::try_find(class)?;
    value.object().filter(|object| object.instance_of(class))
}

/// An object of a class of this extension, kept as the same object like
/// `dates::Date`.
pub struct Object<T>(Zval, PhantomData<T>);

impl<T: RegisteredClass + IntoZval> Object<T> {
    /// A new PHP object holding `value`.
    ///
    /// # Errors
    ///
    /// When PHP cannot create the object.
    pub fn new(value: T) -> ext_php_rs::error::Result<Self> {
        Ok(Self(value.into_zval(false)?, PhantomData))
    }
}

impl<T> Object<T> {
    /// The PHP object, whose address is its identity while this lives.
    pub fn zval(&self) -> &Zval {
        &self.0
    }
}

impl<'a, T: RegisteredClass> Object<T>
where
    &'a T: FromZval<'a>,
{
    /// The Rust value of the object.
    ///
    /// # Errors
    ///
    /// Never: `from_zval` made it from a `T`.
    pub fn get(&'a self) -> PhpResult<&'a T> {
        <&T>::from_zval(&self.0).ok_or_else(|| "an Object holds no T".into())
    }
}

impl<T> Clone for Object<T> {
    fn clone(&self) -> Self {
        Self(self.0.shallow_clone(), PhantomData)
    }
}

impl<'a, T: RegisteredClass> FromZval<'a> for Object<T>
where
    &'a T: FromZval<'a>,
{
    const TYPE: DataType = DataType::object(T::CLASS_NAME);

    fn from_zval(zval: &'a Zval) -> Option<Self> {
        <&T>::from_zval(zval)?;
        Some(Self(zval.shallow_clone(), PhantomData))
    }
}

impl<T: RegisteredClass> IntoZval for Object<T> {
    const TYPE: DataType = DataType::object(T::CLASS_NAME);
    const NULLABLE: bool = false;

    fn set_zval(self, zval: &mut Zval, _persistent: bool) -> ext_php_rs::error::Result<()> {
        *zval = self.0;
        Ok(())
    }
}

/// The Document Properties of a Workbook (§5.6).
#[php_class]
#[php(name = "CellStream\\DocumentProperties")]
#[php(flags = ClassFlags::Final)]
pub struct DocumentProperties {
    title: Option<Bytes>,
    subject: Option<Bytes>,
    author: Option<Bytes>,
    keywords: Option<Bytes>,
    description: Option<Bytes>,
    last_modified_by: Option<Bytes>,
    created: Option<Date>,
    modified: Option<Date>,
}

#[php_impl]
impl DocumentProperties {
    #[expect(clippy::too_many_arguments, reason = "the constructor of §7")]
    fn __construct(
        title: Coerced<Option<Bytes>>,
        subject: Coerced<Option<Bytes>>,
        author: Coerced<Option<Bytes>>,
        keywords: Coerced<Option<Bytes>>,
        description: Coerced<Option<Bytes>>,
        lastModifiedBy: Coerced<Option<Bytes>>,
        created: Option<Date>,
        modified: Option<Date>,
    ) -> Self {
        Self {
            title: title.0,
            subject: subject.0,
            author: author.0,
            keywords: keywords.0,
            description: description.0,
            last_modified_by: lastModifiedBy.0,
            created,
            modified,
        }
    }

    #[php(getter)]
    fn get_title(&self) -> Option<Bytes> {
        self.title.clone()
    }

    #[php(getter)]
    fn get_subject(&self) -> Option<Bytes> {
        self.subject.clone()
    }

    #[php(getter)]
    fn get_author(&self) -> Option<Bytes> {
        self.author.clone()
    }

    #[php(getter)]
    fn get_keywords(&self) -> Option<Bytes> {
        self.keywords.clone()
    }

    #[php(getter)]
    fn get_description(&self) -> Option<Bytes> {
        self.description.clone()
    }

    /// The author of the last change.
    #[php(getter)]
    fn get_last_modified_by(&self) -> Option<Bytes> {
        self.last_modified_by.clone()
    }

    /// When the Workbook was created.
    #[php(getter)]
    fn get_created(&self) -> Option<Date> {
        self.created.clone()
    }

    /// When the Workbook was last changed.
    #[php(getter)]
    fn get_modified(&self) -> Option<Date> {
        self.modified.clone()
    }
}

impl DocumentProperties {
    /// The properties the Core read, with their dates as
    /// `DateTimeImmutable` in UTC (§7.1).
    ///
    /// # Errors
    ///
    /// When PHP cannot create a date.
    pub fn read(core: cellstream::DocumentProperties) -> PhpResult<Self> {
        let bytes = |text: Option<String>| text.as_deref().map(Bytes::from);
        Ok(Self {
            title: bytes(core.title),
            subject: bytes(core.subject),
            author: bytes(core.author),
            keywords: bytes(core.keywords),
            description: bytes(core.description),
            last_modified_by: bytes(core.last_modified_by),
            created: core.created.map(Date::utc).transpose()?,
            modified: core.modified.map(Date::utc).transpose()?,
        })
    }

    /// The properties for the Core, with the instant of each date (7.14a,
    /// user decision).
    ///
    /// # Errors
    ///
    /// `InvalidValue` for a string that is not UTF-8 (§7.1); when
    /// `getTimestamp()` fails.
    pub fn write(&self) -> PhpResult<cellstream::DocumentProperties> {
        let text = |bytes: &Option<Bytes>, property: &str| -> PhpResult<Option<String>> {
            bytes
                .as_ref()
                .map(|bytes| utf8(&bytes.0, property).map(str::to_owned))
                .transpose()
        };
        let mut properties = cellstream::DocumentProperties::default();
        properties.title = text(&self.title, "DocumentProperties::$title")?;
        properties.subject = text(&self.subject, "DocumentProperties::$subject")?;
        properties.author = text(&self.author, "DocumentProperties::$author")?;
        properties.keywords = text(&self.keywords, "DocumentProperties::$keywords")?;
        properties.description = text(&self.description, "DocumentProperties::$description")?;
        properties.last_modified_by = text(
            &self.last_modified_by,
            "DocumentProperties::$lastModifiedBy",
        )?;
        properties.created = self.created.as_ref().map(Date::timestamp).transpose()?;
        properties.modified = self.modified.as_ref().map(Date::timestamp).transpose()?;
        Ok(properties)
    }
}

/// A PHP string kept as its bytes, so that a string that is not UTF-8 reaches
/// the check of the options on opening rather than failing as a `\TypeError`.
#[derive(Clone)]
pub struct Bytes(pub Vec<u8>);

impl From<&str> for Bytes {
    fn from(text: &str) -> Self {
        Self(text.as_bytes().to_vec())
    }
}

impl FromZval<'_> for Bytes {
    const TYPE: DataType = DataType::String;

    fn from_zval(zval: &Zval) -> Option<Self> {
        zval.binary().map(Self)
    }
}

impl IntoZval for Bytes {
    const TYPE: DataType = DataType::String;
    const NULLABLE: bool = false;

    fn set_zval(self, zval: &mut Zval, _persistent: bool) -> ext_php_rs::error::Result<()> {
        zval.set_binary(self.0);
        Ok(())
    }
}

impl StubLiteral for Bytes {
    // Double quotes for "\r\n"; the defaults have no `$` to escape.
    fn stub_literal(&self) -> String {
        format!("\"{}\"", self.0.escape_ascii())
    }
}

/// The options of a csv (§9.4), checked on opening (§7.2).
#[php_class]
#[php(name = "CellStream\\CsvOptions")]
#[php(flags = ClassFlags::Final)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent switches of spec §9.4"
)]
pub struct CsvOptions {
    delimiter: Option<Bytes>,
    enclosure: Bytes,
    escape: Option<Bytes>,
    encoding: Bytes,
    line_ending: Bytes,
    sep_line: bool,
    bom: bool,
    infer_types: bool,
    decimal_separator: Bytes,
    escape_formulas: bool,
}

#[php_impl]
impl CsvOptions {
    // A string default is the Rust expression it contains.
    #[php(defaults(
        enclosure = r#""\"""#,
        encoding = r#""UTF-8""#,
        lineEnding = r#""\r\n""#,
        sepLine = false,
        bom = false,
        inferTypes = false,
        decimalSeparator = r#"".""#,
        escapeFormulas = false,
    ))]
    #[php(optional = delimiter)]
    #[expect(clippy::too_many_arguments, reason = "the constructor of §7")]
    fn __construct(
        delimiter: Coerced<Option<Bytes>>,
        enclosure: Coerced<Bytes>,
        escape: Coerced<Option<Bytes>>,
        encoding: Coerced<Bytes>,
        lineEnding: Coerced<Bytes>,
        sepLine: Coerced<bool>,
        bom: Coerced<bool>,
        inferTypes: Coerced<bool>,
        decimalSeparator: Coerced<Bytes>,
        escapeFormulas: Coerced<bool>,
    ) -> Self {
        Self {
            delimiter: delimiter.0,
            enclosure: enclosure.0,
            escape: escape.0,
            encoding: encoding.0,
            line_ending: lineEnding.0,
            sep_line: sepLine.0,
            bom: bom.0,
            infer_types: inferTypes.0,
            decimal_separator: decimalSeparator.0,
            escape_formulas: escapeFormulas.0,
        }
    }

    /// The field delimiter; `null` is the one of a `sep=` line when reading,
    /// otherwise `,`.
    #[php(getter)]
    fn get_delimiter(&self) -> Option<Bytes> {
        self.delimiter.clone()
    }

    #[php(getter)]
    fn get_enclosure(&self) -> Bytes {
        self.enclosure.clone()
    }

    /// The escape; `null` is off.
    #[php(getter)]
    fn get_escape(&self) -> Option<Bytes> {
        self.escape.clone()
    }

    /// The WHATWG label of the encoding, or `utf-32`, `utf-32le`, `utf-32be`.
    #[php(getter)]
    fn get_encoding(&self) -> Bytes {
        self.encoding.clone()
    }

    /// `"\r\n"`, `"\n"` or `"\r"`; writing only.
    #[php(getter)]
    fn get_line_ending(&self) -> Bytes {
        self.line_ending.clone()
    }

    /// Writes a `sep=` line first; writing only.
    #[php(getter)]
    fn get_sep_line(&self) -> bool {
        self.sep_line
    }

    /// Writes the BOM of a Unicode encoding; writing only.
    #[php(getter)]
    fn get_bom(&self) -> bool {
        self.bom
    }

    /// Type Inference; reading only.
    #[php(getter)]
    fn get_infer_types(&self) -> bool {
        self.infer_types
    }

    /// `.` or `,`.
    #[php(getter)]
    fn get_decimal_separator(&self) -> Bytes {
        self.decimal_separator.clone()
    }

    /// Prefixes `'` to a String a spreadsheet would run as a formula; writing
    /// only.
    #[php(getter)]
    fn get_escape_formulas(&self) -> bool {
        self.escape_formulas
    }
}

impl CsvOptions {
    /// The options of the Core, checked for reading (§9.4).
    ///
    /// # Errors
    ///
    /// `\ValueError` for an invalid option.
    pub fn read_options(&self) -> PhpResult<cellstream::CsvOptions> {
        let options = self.core()?;
        options
            .validate_read()
            .map_err(|error| value_error(error.to_string()))?;
        Ok(options)
    }

    /// The options of the Core, checked for writing (§9.4).
    ///
    /// # Errors
    ///
    /// `\ValueError` for an invalid option.
    pub fn write_options(&self) -> PhpResult<cellstream::CsvOptions> {
        let line_ending = match self.line_ending.0.as_slice() {
            b"\r\n" => LineEnding::CrLf,
            b"\n" => LineEnding::Lf,
            b"\r" => LineEnding::Cr,
            _ => {
                return Err(value_error(
                    r#"CsvOptions::$lineEnding must be "\r\n", "\n" or "\r""#,
                ));
            }
        };
        let options = self.core()?.line_ending(line_ending);
        options
            .validate_write()
            .map_err(|error| value_error(error.to_string()))?;
        Ok(options)
    }

    /// The options of the Core but the line ending, which reading ignores.
    fn core(&self) -> PhpResult<cellstream::CsvOptions> {
        let mut options = cellstream::CsvOptions::default()
            .enclosure(character("enclosure", &self.enclosure)?)
            // A label that is not UTF-8 stays unknown to the Core.
            .encoding(String::from_utf8_lossy(&self.encoding.0))
            .sep_line(self.sep_line)
            .bom(self.bom)
            .infer_types(self.infer_types)
            .decimal_separator(character("decimalSeparator", &self.decimal_separator)?)
            .escape_formulas(self.escape_formulas);
        if let Some(delimiter) = &self.delimiter {
            options = options.delimiter(character("delimiter", delimiter)?);
        }
        if let Some(escape) = &self.escape {
            options = options.escape(character("escape", escape)?);
        }
        Ok(options)
    }
}

/// The character of a one-byte option; the Core checks that it is ASCII.
fn character(option: &str, bytes: &Bytes) -> PhpResult<char> {
    match bytes.0.as_slice() {
        [byte] => Ok(char::from(*byte)),
        other => Err(value_error(format!(
            "CsvOptions::${option} must be one ASCII character, {} bytes given",
            other.len()
        ))),
    }
}
