//! Rich Text of the PHP API (§7): value objects like those of `values.rs`.

use std::cell::OnceCell;

use crate::coerce::Coerced;
use crate::exception::{self, Refused, type_error};
use crate::style::Font;
use crate::values::{Array, Bytes, Object, Readonly, utf8};
use ext_php_rs::boxed::ZBox;
use ext_php_rs::convert::FromZval;
use ext_php_rs::flags::ClassFlags;
use ext_php_rs::prelude::*;
use ext_php_rs::types::ZendHashTable;

/// Adds the classes of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module.class::<RichText>().class::<TextRun>()
}

/// A string made of runs, each with its own Font (§5.1).
#[php_class]
#[php(name = "CellStream\\RichText")]
#[php(flags = ClassFlags::Final)]
pub struct RichText {
    /// A list, without references, so that it never changes.
    runs: Array,
    /// The Rich Text for the Core, which a row being written borrows: made
    /// at the first use, when the runs are checked (Q7).
    core: OnceCell<cellstream::RichText>,
}

impl RichText {
    /// The Rich Text of a Cell read as a PHP object, each run a `TextRun`.
    ///
    /// # Errors
    ///
    /// When PHP cannot create an object.
    pub fn read(core: cellstream::RichText) -> PhpResult<Object<Self>> {
        let mut runs = ZendHashTable::new();
        for run in core.runs() {
            let run = TextRun {
                text: run.text.as_str().into(),
                font: run.font.as_ref().map(Font::read).transpose()?,
            };
            runs.push(run)?;
        }
        Ok(Object::new(Self {
            runs: runs.into(),
            core: OnceCell::from(core),
        })?)
    }

    /// The Rich Text for the Core.
    ///
    /// # Errors
    ///
    /// `\TypeError` for a run that is neither a string nor a `TextRun`;
    /// `InvalidValue` for a string that is not UTF-8 or a colour that is not
    /// hex RGB (§7.1).
    pub fn write(&self) -> Result<&cellstream::RichText, Refused> {
        if let Some(core) = self.core.get() {
            return Ok(core);
        }
        let mut runs = Vec::new();
        for run in self.runs.values() {
            runs.push(if let Some(text) = run.zend_str() {
                cellstream::TextRun::new(utf8(text.as_bytes(), "a string of RichText::$runs")?)
            } else if let Some(run) = <&TextRun>::from_zval(run) {
                run.write()?
            } else {
                return Err(
                    type_error("a run of RichText::$runs is not a string or a TextRun").into(),
                );
            });
        }
        Ok(self.core.get_or_init(|| cellstream::RichText::new(runs)))
    }
}

#[php_impl]
#[expect(
    clippy::unused_self,
    reason = "ext-php-rs calls a setter on the object, and these only throw"
)]
impl RichText {
    fn __construct(runs: &ZendHashTable) -> PhpResult<Self> {
        let mut list: ZBox<ZendHashTable> = ZendHashTable::new();
        for run in runs.values() {
            list.push(run.dereference().shallow_clone())?;
        }
        Ok(Self {
            runs: list.into(),
            core: OnceCell::new(),
        })
    }

    /// The strings and the `TextRun`s, in order.
    #[php(getter)]
    fn get_runs(&self) -> Readonly<Array> {
        self.runs.clone().into()
    }

    #[php(setter)]
    fn set_runs(&mut self, _: Readonly<Array>) {
        exception::readonly::<Self>("runs");
    }
}

/// A run of a Rich Text.
#[php_class]
#[php(name = "CellStream\\TextRun")]
#[php(flags = ClassFlags::Final)]
pub struct TextRun {
    text: Bytes,
    font: Option<Object<Font>>,
}

impl TextRun {
    /// The run for the Core.
    fn write(&self) -> Result<cellstream::TextRun, Refused> {
        let mut run = cellstream::TextRun::new(utf8(&self.text.0, "TextRun::$text")?);
        if let Some(font) = &self.font {
            run.font = Some(font.get()?.write()?);
        }
        Ok(run)
    }
}

#[php_impl]
#[expect(
    clippy::unused_self,
    reason = "ext-php-rs calls a setter on the object, and these only throw"
)]
impl TextRun {
    fn __construct(text: Coerced<Bytes>, font: Option<Object<Font>>) -> Self {
        Self { text: text.0, font }
    }

    #[php(getter)]
    fn get_text(&self) -> Readonly<Bytes> {
        self.text.clone().into()
    }

    #[php(setter)]
    fn set_text(&mut self, _: Readonly<Bytes>) {
        exception::readonly::<Self>("text");
    }

    /// What it does not give, and without it everything, is of the Font of
    /// the Cell.
    #[php(getter)]
    fn get_font(&self) -> Readonly<Option<Object<Font>>> {
        self.font.clone().into()
    }

    #[php(setter)]
    fn set_font(&mut self, _: Readonly<Option<Object<Font>>>) {
        exception::readonly::<Self>("font");
    }
}
