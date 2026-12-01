//! The value objects of the PHP API (§7): pure data, the constructor does not
//! validate (Q7), and a `readonly` property is a property with only a getter
//! (Q14).

// On the module: the lint fires in the code `#[php_impl]` generates beside
// the impl block, for `lastModifiedBy` of `DocumentProperties::__construct`.
#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]

use ext_php_rs::convert::{FromZval, IntoZval};
use ext_php_rs::flags::{ClassFlags, DataType};
use ext_php_rs::prelude::*;
use ext_php_rs::types::Zval;
use ext_php_rs::zend::ClassEntry;

/// Adds the classes of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module.class::<ErrorValue>().class::<DocumentProperties>()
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
