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
use ext_php_rs::exception::PhpException;
use ext_php_rs::flags::{ClassFlags, DataType};
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ZendCallable, ZendObject, Zval};
use ext_php_rs::zend::ClassEntry;
use ext_php_rs::zend::ce;
use std::marker::PhantomData;

use crate::exception;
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
    formula: Option<String>,
    /// `true` with `formula` `None` for a Formula that cannot be translated.
    has_formula: bool,
    style: Option<Object<Style>>,
}

impl Cell {
    /// A Cell read from a Workbook, whose Formula may have no text.
    pub fn read(value: Zval, formula: Option<String>, has_formula: bool) -> Self {
        Self {
            value,
            formula,
            has_formula,
            style: None,
        }
    }

    /// The value, the Formula and the Style to write; a Formula without
    /// text, read and written back, leaves only the value.
    pub fn written(&self) -> (&Zval, Option<&str>, Option<&Object<Style>>) {
        (&self.value, self.formula.as_deref(), self.style.as_ref())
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
        formula: Option<String>,
        style: Option<Object<Style>>,
    ) -> Self {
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
    fn get_formula(&self) -> Option<String> {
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
    code: String,
}

#[php_impl]
impl ErrorValue {
    fn __construct(code: String) -> Self {
        Self { code }
    }

    /// The code, such as `#N/A`.
    #[php(getter)]
    fn get_code(&self) -> String {
        self.code.clone()
    }
}

impl From<&cellstream::ErrorValue> for ErrorValue {
    fn from(error: &cellstream::ErrorValue) -> Self {
        Self {
            code: error.code().to_owned(),
        }
    }
}

impl From<&ErrorValue> for cellstream::ErrorValue {
    fn from(error: &ErrorValue) -> Self {
        Self::from_code(&error.code)
    }
}

/// A `\DateTimeInterface` of the user, kept as the same object: the getter
/// gives back what the constructor got (`===`).
pub struct Date(Zval);

impl Clone for Date {
    fn clone(&self) -> Self {
        Self(self.0.shallow_clone())
    }
}

impl FromZval<'_> for Date {
    const TYPE: DataType = DataType::object("DateTimeInterface");

    fn from_zval(zval: &Zval) -> Option<Self> {
        let interface = ClassEntry::try_find("DateTimeInterface")?;
        let object = zval.object()?;
        object
            .instance_of(interface)
            .then(|| Self(zval.shallow_clone()))
    }
}

impl IntoZval for Date {
    const TYPE: DataType = DataType::object("DateTimeInterface");
    const NULLABLE: bool = false;

    fn set_zval(self, zval: &mut Zval, _persistent: bool) -> ext_php_rs::error::Result<()> {
        *zval = self.0;
        Ok(())
    }
}

/// An object of a class of this extension, kept as the same object like
/// `Date`.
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
    title: Option<String>,
    subject: Option<String>,
    author: Option<String>,
    keywords: Option<String>,
    description: Option<String>,
    last_modified_by: Option<String>,
    created: Option<Date>,
    modified: Option<Date>,
}

#[php_impl]
impl DocumentProperties {
    #[expect(clippy::too_many_arguments, reason = "the constructor of §7")]
    fn __construct(
        title: Option<String>,
        subject: Option<String>,
        author: Option<String>,
        keywords: Option<String>,
        description: Option<String>,
        lastModifiedBy: Option<String>,
        created: Option<Date>,
        modified: Option<Date>,
    ) -> Self {
        Self {
            title,
            subject,
            author,
            keywords,
            description,
            last_modified_by: lastModifiedBy,
            created,
            modified,
        }
    }

    #[php(getter)]
    fn get_title(&self) -> Option<String> {
        self.title.clone()
    }

    #[php(getter)]
    fn get_subject(&self) -> Option<String> {
        self.subject.clone()
    }

    #[php(getter)]
    fn get_author(&self) -> Option<String> {
        self.author.clone()
    }

    #[php(getter)]
    fn get_keywords(&self) -> Option<String> {
        self.keywords.clone()
    }

    #[php(getter)]
    fn get_description(&self) -> Option<String> {
        self.description.clone()
    }

    /// The author of the last change.
    #[php(getter)]
    fn get_last_modified_by(&self) -> Option<String> {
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
    pub fn read(properties: cellstream::DocumentProperties) -> PhpResult<Self> {
        Ok(Self {
            title: properties.title,
            subject: properties.subject,
            author: properties.author,
            keywords: properties.keywords,
            description: properties.description,
            last_modified_by: properties.last_modified_by,
            created: properties.created.map(utc).transpose()?,
            modified: properties.modified.map(utc).transpose()?,
        })
    }

    /// The properties for the Core, with the instant of each date (7.14a,
    /// user decision).
    ///
    /// # Errors
    ///
    /// When `getTimestamp()` fails.
    pub fn write(&self) -> PhpResult<cellstream::DocumentProperties> {
        let instant = |date: &Option<Date>| -> PhpResult<Option<cellstream::Timestamp>> {
            let Some(Date(date)) = date else {
                return Ok(None);
            };
            let seconds = date.try_call_method("getTimestamp", vec![])?;
            let seconds = seconds.long().ok_or("getTimestamp() gave no int")?;
            Ok(Some(cellstream::Timestamp::from_unix_seconds(seconds)))
        };
        let mut properties = cellstream::DocumentProperties::default();
        properties.title.clone_from(&self.title);
        properties.subject.clone_from(&self.subject);
        properties.author.clone_from(&self.author);
        properties.keywords.clone_from(&self.keywords);
        properties.description.clone_from(&self.description);
        properties
            .last_modified_by
            .clone_from(&self.last_modified_by);
        properties.created = instant(&self.created)?;
        properties.modified = instant(&self.modified)?;
        Ok(properties)
    }
}

/// `$timestamp` as a `DateTimeImmutable` in the time zone `UTC`, rather than
/// the `+00:00` that `@` gives.
fn utc(timestamp: cellstream::Timestamp) -> PhpResult<Date> {
    let zone = ZendCallable::try_from_name("timezone_open")?.try_call(vec![&"UTC"])?;
    let date = ZendCallable::try_from_name("date_create_immutable")?
        .try_call(vec![&format!("@{}", timestamp.unix_seconds())])?;
    Ok(Date(date.try_call_method("setTimezone", vec![&zone])?))
}

/// `date_time` as a `DateTimeImmutable` in the time zone of
/// `date_default_timezone_get()`, with its wall time unchanged (§7.1).
///
/// # Errors
///
/// When PHP cannot create the date.
pub fn wall_time(date_time: cellstream::DateTime) -> PhpResult<Date> {
    let date = date_time.date();
    let text = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:06}",
        date.year(),
        date.month(),
        date.day(),
        date_time.hour(),
        date_time.minute(),
        date_time.second(),
        date_time.microsecond()
    );
    let created = ZendCallable::try_from_name("date_create_immutable")?.try_call(vec![&text])?;
    if created.object().is_none() {
        return Err(format!("PHP cannot create the date {text}").into());
    }
    Ok(Date(created))
}

/// The wall time of the `\DateTimeInterface` `date`, its time zone ignored
/// (§7.1).
///
/// # Errors
///
/// `InvalidValue` for a year outside 1..=9999, which a `DateTime` does not
/// hold.
pub fn date_time_of(date: &ZendObject) -> PhpResult<cellstream::DateTime> {
    let text = date.try_call_method("format", vec![&"Y-m-d H:i:s.u"])?;
    let text = text.string().ok_or("format() gave no string")?;
    // A negative year starts with '-', so its first field is empty.
    let mut fields = text.split(['-', ' ', ':', '.']);
    let mut field = || fields.next()?.parse::<u32>().ok();
    let made = (|| {
        let date = cellstream::Date::new(
            field()?.try_into().ok()?,
            field()?.try_into().ok()?,
            field()?.try_into().ok()?,
        )?;
        cellstream::DateTime::new(
            date,
            field()?.try_into().ok()?,
            field()?.try_into().ok()?,
            field()?.try_into().ok()?,
            field()?,
        )
    })();
    made.ok_or_else(|| {
        exception::invalid_value(&format!("the date {text} is outside the years 1 to 9999"))
    })
}

/// The Duration of the `DateInterval` `interval`: a day is 24 hours, and the
/// days of `diff()` count its years and months (§7.1, 7.13b, user decision).
///
/// # Errors
///
/// `InvalidValue` for years or months without the days of `diff()`, which
/// have no fixed length, and for a span beyond the microseconds of an `i64`.
pub fn duration_of(interval: &ZendObject) -> PhpResult<cellstream::Duration> {
    // The properties, not format(), whose %h and the like wrap at 32 bits.
    let field = |name: &str| interval.get_property::<i64>(name);
    // days is false for a DateInterval that diff() did not make.
    let days = match field("days").ok() {
        Some(days) => days,
        None if field("y")? == 0 && field("m")? == 0 => field("d")?,
        None => {
            return Err(exception::invalid_value(
                "a DateInterval with years or months and no days of diff() has no fixed length",
            ));
        }
    };
    let (hours, minutes, seconds) = (field("h")?, field("i")?, field("s")?);
    let invert = field("invert")? != 0;
    let fraction = (interval.get_property::<f64>("f")? * 1e6).round();
    let span = (|| {
        // Also false for NaN.
        #[expect(clippy::cast_possible_truncation, reason = "within an i64, checked")]
        let fraction = (fraction.abs() < 9.2e18).then_some(fraction as i64)?;
        let hours = days.checked_mul(24)?.checked_add(hours)?;
        let minutes = hours.checked_mul(60)?.checked_add(minutes)?;
        let seconds = minutes.checked_mul(60)?.checked_add(seconds)?;
        let micros = seconds.checked_mul(1_000_000)?.checked_add(fraction)?;
        if invert {
            micros.checked_neg()
        } else {
            Some(micros)
        }
    })();
    span.map(cellstream::Duration::from_micros).ok_or_else(|| {
        exception::invalid_value("a DateInterval is beyond the microseconds of an i64")
    })
}

/// `duration` as a `DateInterval` in hours, minutes, seconds and `f`, without
/// days, as `new DateInterval('PT36H30M')`, with `invert` when negative
/// (§7.1).
///
/// # Errors
///
/// When PHP cannot create the interval.
pub fn interval(duration: cellstream::Duration) -> PhpResult<Zval> {
    let micros = duration.as_micros();
    let span = std::time::Duration::from_micros(micros.unsigned_abs());
    let seconds = span.as_secs();
    let spec = format!(
        "PT{}H{}M{}S",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    );
    let class = ClassEntry::try_find("DateInterval").ok_or("DateInterval is missing")?;
    let mut interval = ZendObject::new(class).into_zval(false)?;
    interval.try_call_method("__construct", vec![&spec])?;
    let object = interval
        .object_mut()
        .ok_or("the DateInterval is not an object")?;
    object.set_property("f", f64::from(span.subsec_micros()) / 1e6)?;
    object.set_property("invert", i64::from(micros < 0))?;
    Ok(interval)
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
    #[expect(clippy::fn_params_excessive_bools, reason = "the constructor of §7")]
    fn __construct(
        delimiter: Option<Bytes>,
        enclosure: Bytes,
        escape: Option<Bytes>,
        encoding: Bytes,
        lineEnding: Bytes,
        sepLine: bool,
        bom: bool,
        inferTypes: bool,
        decimalSeparator: Bytes,
        escapeFormulas: bool,
    ) -> Self {
        Self {
            delimiter,
            enclosure,
            escape,
            encoding,
            line_ending: lineEnding,
            sep_line: sepLine,
            bom,
            infer_types: inferTypes,
            decimal_separator: decimalSeparator,
            escape_formulas: escapeFormulas,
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

fn value_error(message: impl Into<String>) -> PhpException {
    PhpException::new(message.into(), 0, ce::value_error())
}
