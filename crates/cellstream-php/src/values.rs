//! The value objects of the PHP API (§7): pure data, the constructor does not
//! validate (Q7), and a `readonly` property has a getter returning
//! `Readonly` and a setter throwing PHP's `\Error` (§7.2, #468).

// On the module: the lint fires in the code `#[php_impl]` generates beside
// the impl block, for `lastModifiedBy` of `DocumentProperties::__construct`.
#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]
#![expect(
    clippy::unused_self,
    reason = "ext-php-rs calls a setter on the object, and these only throw"
)]

use cellstream::{CellRef, LineEnding, PropertyValue, Value};
use ext_php_rs::boxed::ZBox;
use ext_php_rs::class::RegisteredClass;
use ext_php_rs::convert::{FromZval, IntoZval, StubLiteral};
use ext_php_rs::flags::{ClassFlags, DataType};
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ZendHashTable, ZendObject, Zval};
use ext_php_rs::zend::ClassEntry;
use std::marker::PhantomData;

use crate::coerce::Coerced;
use crate::dates::Date;
use crate::enums::{ArrayKind, DateOrder};
use crate::exception::{self, Refused, type_error, value_error};
use crate::rich_text::RichText;
use crate::style::Style;
use crate::{sheet, writer};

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
    /// The runs of the value: read, it is their text; given to the
    /// constructor, it is this object.
    rich_text: Option<Object<RichText>>,
    formula: Option<Bytes>,
    /// `true` with `formula` `None` for a Formula that cannot be translated.
    has_formula: bool,
    style: Option<Object<Style>>,
    array_kind: Option<ArrayKind>,
    /// In A1 notation, not checked (Q7).
    array_range: Option<Bytes>,
}

impl Cell {
    /// The Cell `cell` read from a Workbook, whose Formula may have no text,
    /// with its Value as the PHP `value`.
    ///
    /// # Errors
    ///
    /// When PHP cannot create an object.
    pub fn read(value: Zval, cell: &CellRef<'_>) -> PhpResult<Self> {
        Ok(Self {
            value,
            rich_text: cell.rich_text().map(RichText::read).transpose()?,
            formula: cell.formula().map(|formula| (*formula).into()),
            has_formula: cell.has_formula(),
            style: None,
            array_kind: cell.array_kind().map(Into::into),
            array_range: cell
                .array_range()
                .map(|range| range.to_string().as_str().into()),
        })
    }

    /// The value, with its runs if it has them, the Formula and the Style to
    /// write; a Formula without text, read and written back, leaves only the
    /// value.
    pub fn written(&self) -> (&Zval, Option<&Bytes>, Option<&Object<Style>>) {
        let value = self.rich_text.as_ref().map_or(&self.value, Object::zval);
        (value, self.formula.as_ref(), self.style.as_ref())
    }

    /// The kind and the range of the array Formula to write: none for a
    /// Formula without text, which leaves only the value (§5.2).
    pub fn written_array(&self) -> (Option<ArrayKind>, Option<&Bytes>) {
        if self.has_formula && self.formula.is_none() {
            return (None, None);
        }
        (self.array_kind, self.array_range.as_ref())
    }

    /// Gives a Cell read its Style.
    pub fn set_read_style(&mut self, style: Object<Style>) {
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
        arrayKind: Option<ArrayKind>,
        arrayRange: Coerced<Option<Bytes>>,
    ) -> Self {
        let Coerced(formula) = formula;
        Self {
            value: value.map_or_else(Zval::null, Zval::shallow_clone),
            rich_text: value.and_then(|value| Object::from_zval(value.dereference())),
            has_formula: formula.is_some(),
            formula,
            style,
            array_kind: arrayKind,
            array_range: arrayRange.0,
        }
    }

    #[php(getter)]
    fn get_value(&self) -> Readonly<Zval> {
        self.value.shallow_clone().into()
    }

    #[php(setter)]
    fn set_value(&mut self, _: Readonly<Zval>) {
        exception::readonly::<Self>("value");
    }

    /// The runs of a string with Fonts of its own.
    #[php(getter)]
    fn get_rich_text(&self) -> Readonly<Option<Object<RichText>>> {
        self.rich_text.clone().into()
    }

    #[php(setter)]
    fn set_rich_text(&mut self, _: Readonly<Option<Object<RichText>>>) {
        exception::readonly::<Self>("richText");
    }

    /// In Canonical Formula Syntax, with its `=`.
    #[php(getter)]
    fn get_formula(&self) -> Readonly<Option<Bytes>> {
        self.formula.clone().into()
    }

    #[php(setter)]
    fn set_formula(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("formula");
    }

    #[php(getter)]
    fn get_has_formula(&self) -> Readonly<bool> {
        self.has_formula.into()
    }

    #[php(setter)]
    fn set_has_formula(&mut self, _: Readonly<bool>) {
        exception::readonly::<Self>("hasFormula");
    }

    #[php(getter)]
    fn get_style(&self) -> Readonly<Option<Object<Style>>> {
        self.style.clone().into()
    }

    #[php(setter)]
    fn set_style(&mut self, _: Readonly<Option<Object<Style>>>) {
        exception::readonly::<Self>("style");
    }

    /// The kind of an array Formula.
    #[php(getter)]
    fn get_array_kind(&self) -> Readonly<Option<ArrayKind>> {
        self.array_kind.into()
    }

    #[php(setter)]
    fn set_array_kind(&mut self, _: Readonly<Option<ArrayKind>>) {
        exception::readonly::<Self>("arrayKind");
    }

    /// The Cells of an array Formula, in A1 notation.
    #[php(getter)]
    fn get_array_range(&self) -> Readonly<Option<Bytes>> {
        self.array_range.clone().into()
    }

    #[php(setter)]
    fn set_array_range(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("arrayRange");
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
    fn get_code(&self) -> Readonly<Bytes> {
        self.code.clone().into()
    }

    #[php(setter)]
    fn set_code(&mut self, _: Readonly<Bytes>) {
        exception::readonly::<Self>("code");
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
    pub fn write(&self) -> Result<cellstream::ErrorValue, Refused> {
        utf8(&self.code.0, "ErrorValue::$code").map(cellstream::ErrorValue::from_code)
    }
}

/// `bytes` as text, or the `InvalidValue` of `what` that is not UTF-8
/// (§7.1, user decision).
///
/// # Errors
///
/// `InvalidValue` when `bytes` is not UTF-8.
pub fn utf8<'a>(bytes: &'a [u8], what: &str) -> Result<&'a str, Refused> {
    std::str::from_utf8(bytes).map_err(|_| exception::invalid_value(format!("{what} is not UTF-8")))
}

/// `options` with the password of the argument `name`, if there is one.
///
/// # Errors
///
/// `InvalidValue` when the password is not UTF-8.
pub fn with_password<O>(
    options: O,
    password: Option<Bytes>,
    name: &str,
    set: impl FnOnce(O, &str) -> O,
) -> Result<O, Refused> {
    match password {
        Some(Bytes(password)) => Ok(set(options, utf8(&password, name)?)),
        None => Ok(options),
    }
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

/// The type of a property of the Binding, all `readonly` (§7.2, #468): the
/// getter returns the value, and every value assigned converts, so the setter
/// throws the `\Error` of PHP for a value of any type instead of ext-php-rs
/// its `\Exception` for a type that does not convert.
pub struct Readonly<T>(Option<T>);

impl<T> From<T> for Readonly<T> {
    fn from(value: T) -> Self {
        Self(Some(value))
    }
}

impl<T> FromZval<'_> for Readonly<T> {
    const TYPE: DataType = DataType::Mixed;

    fn from_zval(_: &Zval) -> Option<Self> {
        Some(Self(None))
    }
}

impl<T: IntoZval> IntoZval for Readonly<T> {
    const TYPE: DataType = T::TYPE;
    const NULLABLE: bool = T::NULLABLE;

    fn set_zval(self, zval: &mut Zval, persistent: bool) -> ext_php_rs::error::Result<()> {
        self.0.set_zval(zval, persistent)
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
    category: Option<Bytes>,
    manager: Option<Bytes>,
    company: Option<Bytes>,
    status: Option<Bytes>,
    custom: Array,
}

#[php_impl]
impl DocumentProperties {
    #[php(defaults(custom = Array::default()))]
    #[php(optional = title)]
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
        category: Coerced<Option<Bytes>>,
        manager: Coerced<Option<Bytes>>,
        company: Coerced<Option<Bytes>>,
        status: Coerced<Option<Bytes>>,
        custom: Array,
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
            category: category.0,
            manager: manager.0,
            company: company.0,
            status: status.0,
            custom,
        }
    }

    #[php(getter)]
    fn get_title(&self) -> Readonly<Option<Bytes>> {
        self.title.clone().into()
    }

    #[php(setter)]
    fn set_title(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("title");
    }

    #[php(getter)]
    fn get_subject(&self) -> Readonly<Option<Bytes>> {
        self.subject.clone().into()
    }

    #[php(setter)]
    fn set_subject(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("subject");
    }

    #[php(getter)]
    fn get_author(&self) -> Readonly<Option<Bytes>> {
        self.author.clone().into()
    }

    #[php(setter)]
    fn set_author(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("author");
    }

    #[php(getter)]
    fn get_keywords(&self) -> Readonly<Option<Bytes>> {
        self.keywords.clone().into()
    }

    #[php(setter)]
    fn set_keywords(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("keywords");
    }

    #[php(getter)]
    fn get_description(&self) -> Readonly<Option<Bytes>> {
        self.description.clone().into()
    }

    #[php(setter)]
    fn set_description(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("description");
    }

    /// The author of the last change.
    #[php(getter)]
    fn get_last_modified_by(&self) -> Readonly<Option<Bytes>> {
        self.last_modified_by.clone().into()
    }

    #[php(setter)]
    fn set_last_modified_by(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("lastModifiedBy");
    }

    /// When the Workbook was created.
    #[php(getter)]
    fn get_created(&self) -> Readonly<Option<Date>> {
        self.created.clone().into()
    }

    #[php(setter)]
    fn set_created(&mut self, _: Readonly<Option<Date>>) {
        exception::readonly::<Self>("created");
    }

    /// When the Workbook was last changed.
    #[php(getter)]
    fn get_modified(&self) -> Readonly<Option<Date>> {
        self.modified.clone().into()
    }

    #[php(setter)]
    fn set_modified(&mut self, _: Readonly<Option<Date>>) {
        exception::readonly::<Self>("modified");
    }

    #[php(getter)]
    fn get_category(&self) -> Readonly<Option<Bytes>> {
        self.category.clone().into()
    }

    #[php(setter)]
    fn set_category(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("category");
    }

    #[php(getter)]
    fn get_manager(&self) -> Readonly<Option<Bytes>> {
        self.manager.clone().into()
    }

    #[php(setter)]
    fn set_manager(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("manager");
    }

    #[php(getter)]
    fn get_company(&self) -> Readonly<Option<Bytes>> {
        self.company.clone().into()
    }

    #[php(setter)]
    fn set_company(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("company");
    }

    /// The status, such as "Draft" or "Final".
    #[php(getter)]
    fn get_status(&self) -> Readonly<Option<Bytes>> {
        self.status.clone().into()
    }

    #[php(setter)]
    fn set_status(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("status");
    }

    /// The custom properties, by name.
    #[php(getter)]
    fn get_custom(&self) -> Readonly<Array> {
        self.custom.clone().into()
    }

    #[php(setter)]
    fn set_custom(&mut self, _: Readonly<Array>) {
        exception::readonly::<Self>("custom");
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
        let mut custom = ZendHashTable::new();
        for (name, value) in core.custom {
            let value = match value {
                PropertyValue::String(text) => text.into_zval(false)?,
                PropertyValue::Number(number) => sheet::value(&Value::Number(number))?,
                PropertyValue::Bool(value) => value.into_zval(false)?,
                PropertyValue::Timestamp(date) => Date::utc(date)?.into_zval(false)?,
                // A panic is a PHP `\Error` (§7.3), until the Binding learns it.
                _ => unreachable!("the Core has a PropertyValue without a PHP mapping"),
            };
            // As in PHP, a name such as "42" becomes the int 42.
            custom.insert(name, value)?;
        }
        Ok(Self {
            custom: Array::from(custom),
            title: bytes(core.title),
            subject: bytes(core.subject),
            author: bytes(core.author),
            keywords: bytes(core.keywords),
            description: bytes(core.description),
            last_modified_by: bytes(core.last_modified_by),
            created: core.created.map(Date::utc).transpose()?,
            modified: core.modified.map(Date::utc).transpose()?,
            category: bytes(core.category),
            manager: bytes(core.manager),
            company: bytes(core.company),
            status: bytes(core.status),
        })
    }

    /// The properties for the Core, with the instant of each date (7.14a,
    /// user decision).
    ///
    /// # Errors
    ///
    /// `InvalidValue` for a string that is not UTF-8 or an `int` beyond
    /// ±2^53 (§7.1); `\TypeError` for a custom property of another type;
    /// when `getTimestamp()` fails.
    pub fn write(&self) -> PhpResult<cellstream::DocumentProperties> {
        let text = |bytes: &Option<Bytes>, property: &str| -> Result<Option<String>, Refused> {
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
        properties.category = text(&self.category, "DocumentProperties::$category")?;
        properties.manager = text(&self.manager, "DocumentProperties::$manager")?;
        properties.company = text(&self.company, "DocumentProperties::$company")?;
        properties.status = text(&self.status, "DocumentProperties::$status")?;
        for (name, value) in self.custom.0.array().into_iter().flatten() {
            let value = value.dereference();
            // A null is not set, as for a null title (user decision, #827 11.4a).
            if value.is_null() {
                continue;
            }
            let name = String::try_from(name).map_err(|_| {
                exception::invalid_value("a key of DocumentProperties::$custom is not UTF-8")
            })?;
            let value = custom_value(&name, value)?;
            properties.custom.push((name, value));
        }
        Ok(properties)
    }
}

/// The value of the custom property `name` for the Core (§7.1).
fn custom_value(name: &str, value: &Zval) -> PhpResult<PropertyValue> {
    if let Some(text) = value.zend_str() {
        let what = format!("DocumentProperties::$custom[{name:?}]");
        return Ok(PropertyValue::String(
            utf8(text.as_bytes(), &what)?.to_owned(),
        ));
    }
    if let Some(date) = Date::from_zval(value) {
        return date.timestamp().map(PropertyValue::Timestamp);
    }
    if let Some(value) = value.bool() {
        return Ok(PropertyValue::Bool(value));
    }
    if (value.is_long() || value.is_double())
        && let Value::Number(number) = writer::value_of(value)?
    {
        return Ok(PropertyValue::Number(number));
    }
    Err(type_error(format!(
        "DocumentProperties::$custom[{name:?}] is not a string, an int, a float, a bool or a \
         DateTimeInterface"
    )))
}

/// A PHP array kept as it is, a copy for who writes in it. The default is a
/// null that becomes the empty array in `set_zval`: `cargo php stubs` makes
/// it without the engine, which allocates an array.
pub struct Array(Zval);

impl Array {
    /// The PHP list of `items`.
    ///
    /// # Errors
    ///
    /// When PHP cannot create an item.
    pub fn list<T: IntoZval>(items: Vec<T>) -> PhpResult<Self> {
        Ok(Self(items.into_zval(false)?))
    }

    /// The values, in order.
    pub fn values(&self) -> impl Iterator<Item = &Zval> {
        self.0.array().into_iter().flat_map(ZendHashTable::values)
    }
}

impl Default for Array {
    fn default() -> Self {
        Self(Zval::null())
    }
}

impl From<ZBox<ZendHashTable>> for Array {
    fn from(table: ZBox<ZendHashTable>) -> Self {
        let mut array = Zval::new();
        array.set_hashtable(table);
        Self(array)
    }
}

impl Clone for Array {
    fn clone(&self) -> Self {
        Self(self.0.shallow_clone())
    }
}

impl FromZval<'_> for Array {
    const TYPE: DataType = DataType::Array;

    fn from_zval(zval: &Zval) -> Option<Self> {
        zval.is_array().then(|| Self(zval.shallow_clone()))
    }
}

impl IntoZval for Array {
    const TYPE: DataType = DataType::Array;
    const NULLABLE: bool = false;

    fn set_zval(self, zval: &mut Zval, _persistent: bool) -> ext_php_rs::error::Result<()> {
        *zval = if self.0.is_null() {
            Self::from(ZendHashTable::new()).0
        } else {
            self.0
        };
        Ok(())
    }
}

impl StubLiteral for Array {
    // Only of the default, the empty array.
    fn stub_literal(&self) -> String {
        "[]".to_owned()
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
    date_order: Option<DateOrder>,
    date_separator: Option<Bytes>,
    thousands_separator: Option<Bytes>,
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
        dateOrder: Option<DateOrder>,
        dateSeparator: Coerced<Option<Bytes>>,
        thousandsSeparator: Coerced<Option<Bytes>>,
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
            date_order: dateOrder,
            date_separator: dateSeparator.0,
            thousands_separator: thousandsSeparator.0,
        }
    }

    /// The field delimiter; `null` is the one of a `sep=` line when reading,
    /// otherwise `,`.
    #[php(getter)]
    fn get_delimiter(&self) -> Readonly<Option<Bytes>> {
        self.delimiter.clone().into()
    }

    #[php(setter)]
    fn set_delimiter(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("delimiter");
    }

    #[php(getter)]
    fn get_enclosure(&self) -> Readonly<Bytes> {
        self.enclosure.clone().into()
    }

    #[php(setter)]
    fn set_enclosure(&mut self, _: Readonly<Bytes>) {
        exception::readonly::<Self>("enclosure");
    }

    /// The escape; `null` is off.
    #[php(getter)]
    fn get_escape(&self) -> Readonly<Option<Bytes>> {
        self.escape.clone().into()
    }

    #[php(setter)]
    fn set_escape(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("escape");
    }

    /// The WHATWG label of the encoding, or `utf-32`, `utf-32le`, `utf-32be`.
    #[php(getter)]
    fn get_encoding(&self) -> Readonly<Bytes> {
        self.encoding.clone().into()
    }

    #[php(setter)]
    fn set_encoding(&mut self, _: Readonly<Bytes>) {
        exception::readonly::<Self>("encoding");
    }

    /// `"\r\n"`, `"\n"` or `"\r"`; writing only.
    #[php(getter)]
    fn get_line_ending(&self) -> Readonly<Bytes> {
        self.line_ending.clone().into()
    }

    #[php(setter)]
    fn set_line_ending(&mut self, _: Readonly<Bytes>) {
        exception::readonly::<Self>("lineEnding");
    }

    /// Writes a `sep=` line first; writing only.
    #[php(getter)]
    fn get_sep_line(&self) -> Readonly<bool> {
        self.sep_line.into()
    }

    #[php(setter)]
    fn set_sep_line(&mut self, _: Readonly<bool>) {
        exception::readonly::<Self>("sepLine");
    }

    /// Writes the BOM of a Unicode encoding; writing only.
    #[php(getter)]
    fn get_bom(&self) -> Readonly<bool> {
        self.bom.into()
    }

    #[php(setter)]
    fn set_bom(&mut self, _: Readonly<bool>) {
        exception::readonly::<Self>("bom");
    }

    /// Type Inference; reading only.
    #[php(getter)]
    fn get_infer_types(&self) -> Readonly<bool> {
        self.infer_types.into()
    }

    #[php(setter)]
    fn set_infer_types(&mut self, _: Readonly<bool>) {
        exception::readonly::<Self>("inferTypes");
    }

    /// `.` or `,`.
    #[php(getter)]
    fn get_decimal_separator(&self) -> Readonly<Bytes> {
        self.decimal_separator.clone().into()
    }

    #[php(setter)]
    fn set_decimal_separator(&mut self, _: Readonly<Bytes>) {
        exception::readonly::<Self>("decimalSeparator");
    }

    /// Prefixes `'` to a String a spreadsheet would run as a formula; writing
    /// only.
    #[php(getter)]
    fn get_escape_formulas(&self) -> Readonly<bool> {
        self.escape_formulas.into()
    }

    #[php(setter)]
    fn set_escape_formulas(&mut self, _: Readonly<bool>) {
        exception::readonly::<Self>("escapeFormulas");
    }

    /// The order of the local dates that Type Inference recognises; reading
    /// only.
    #[php(getter)]
    fn get_date_order(&self) -> Readonly<Option<DateOrder>> {
        self.date_order.into()
    }

    #[php(setter)]
    fn set_date_order(&mut self, _: Readonly<Option<DateOrder>>) {
        exception::readonly::<Self>("dateOrder");
    }

    /// The separator of the local dates: `/`, `-` or `.`; reading only.
    #[php(getter)]
    fn get_date_separator(&self) -> Readonly<Option<Bytes>> {
        self.date_separator.clone().into()
    }

    #[php(setter)]
    fn set_date_separator(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("dateSeparator");
    }

    /// The separator of the thousands that Type Inference recognises;
    /// reading only.
    #[php(getter)]
    fn get_thousands_separator(&self) -> Readonly<Option<Bytes>> {
        self.thousands_separator.clone().into()
    }

    #[php(setter)]
    fn set_thousands_separator(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("thousandsSeparator");
    }
}

impl CsvOptions {
    /// The options of the Core, checked for reading (§9.4).
    ///
    /// # Errors
    ///
    /// `\ValueError` for an invalid option.
    pub fn read_options(&self) -> PhpResult<cellstream::CsvOptions> {
        let mut options = self.core()?;
        match (self.date_order, &self.date_separator) {
            (Some(order), Some(separator)) => {
                options = options.date_order(order.into(), character("dateSeparator", separator)?);
            }
            (None, None) => {}
            _ => {
                return Err(value_error(
                    "CsvOptions::$dateOrder and CsvOptions::$dateSeparator must be given together",
                ));
            }
        }
        if let Some(separator) = &self.thousands_separator {
            // Not `character`: U+00A0 and U+202F are more than one byte.
            let text = std::str::from_utf8(&separator.0).unwrap_or_default();
            let mut characters = text.chars();
            let (Some(separator), None) = (characters.next(), characters.next()) else {
                return Err(value_error(
                    "CsvOptions::$thousandsSeparator must be one UTF-8 character",
                ));
            };
            options = options.thousands_separator(separator);
        }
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

    /// The options of the Core but those that only reading or only writing
    /// checks: the local forms and the line ending.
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
