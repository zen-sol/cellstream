//! The enums of the PHP API (§7).

use ext_php_rs::prelude::*;

/// Adds the enums of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module
        .enumeration::<Format>()
        .enumeration::<SheetVisibility>()
        .enumeration::<StyleFidelity>()
        .enumeration::<Underline>()
        .enumeration::<BorderStyle>()
        .enumeration::<HAlign>()
        .enumeration::<VAlign>()
}

/// Whether a Sheet shows in the tabs.
#[php_enum]
#[php(name = "CellStream\\SheetVisibility")]
#[derive(Clone, Copy)]
pub enum SheetVisibility {
    Visible,
    Hidden,
    VeryHidden,
}

impl From<cellstream::SheetVisibility> for SheetVisibility {
    fn from(visibility: cellstream::SheetVisibility) -> Self {
        match visibility {
            cellstream::SheetVisibility::Visible => Self::Visible,
            cellstream::SheetVisibility::Hidden => Self::Hidden,
            cellstream::SheetVisibility::VeryHidden => Self::VeryHidden,
            // A panic is a PHP `\Error` (§7.3), until the Binding learns it.
            _ => unreachable!("the Core has a visibility without a PHP case"),
        }
    }
}

/// `From` the enum of the Core with the same name and these cases, and back.
macro_rules! from_core {
    ($name:ident { $($case:ident),* $(,)? }) => {
        impl From<cellstream::$name> for $name {
            fn from(value: cellstream::$name) -> Self {
                match value {
                    $(cellstream::$name::$case => Self::$case,)*
                    // A panic is a PHP `\Error` (§7.3), until the Binding learns it.
                    _ => unreachable!(concat!("the Core has a ", stringify!($name), " without a PHP case")),
                }
            }
        }

        impl From<$name> for cellstream::$name {
            fn from(value: $name) -> Self {
                match value {
                    $($name::$case => Self::$case,)*
                }
            }
        }
    };
}

from_core!(Underline { Single, Double });
from_core!(BorderStyle {
    Thin,
    Medium,
    Dashed,
    Dotted,
    Thick,
    Double,
    Hair,
    MediumDashed,
    DashDot,
    MediumDashDot,
    DashDotDot,
    MediumDashDotDot,
    SlantDashDot,
});
from_core!(HAlign {
    General,
    Left,
    Center,
    Right,
    Fill,
    Justify,
    CenterContinuous,
    Distributed,
});
from_core!(VAlign {
    Top,
    Center,
    Bottom,
    Justify,
    Distributed,
});

/// What the Writer does with a Style the File Format cannot represent.
#[php_enum]
#[php(name = "CellStream\\StyleFidelity")]
#[derive(Clone, Copy)]
pub enum StyleFidelity {
    Approximate,
    Strict,
}

from_core!(StyleFidelity {
    Approximate,
    Strict,
});

impl ext_php_rs::convert::StubLiteral for StyleFidelity {
    fn stub_literal(&self) -> String {
        match self {
            Self::Approximate => "\\CellStream\\StyleFidelity::Approximate",
            Self::Strict => "\\CellStream\\StyleFidelity::Strict",
        }
        .into()
    }
}

/// The underline of a Font.
#[php_enum]
#[php(name = "CellStream\\Underline")]
#[derive(Clone, Copy)]
pub enum Underline {
    Single,
    Double,
}

/// The line of a Border.
#[php_enum]
#[php(name = "CellStream\\BorderStyle")]
#[derive(Clone, Copy)]
pub enum BorderStyle {
    Thin,
    Medium,
    Dashed,
    Dotted,
    Thick,
    Double,
    Hair,
    MediumDashed,
    DashDot,
    MediumDashDot,
    DashDotDot,
    MediumDashDotDot,
    SlantDashDot,
}

/// The horizontal alignment of a Style.
#[php_enum]
#[php(name = "CellStream\\HAlign")]
#[derive(Clone, Copy)]
pub enum HAlign {
    General,
    Left,
    Center,
    Right,
    Fill,
    Justify,
    CenterContinuous,
    Distributed,
}

/// The vertical alignment of a Style.
#[php_enum]
#[php(name = "CellStream\\VAlign")]
#[derive(Clone, Copy)]
pub enum VAlign {
    Top,
    Center,
    Bottom,
    Justify,
    Distributed,
}

/// A File Format, backed by its extension.
#[php_enum]
#[php(name = "CellStream\\Format")]
pub enum Format {
    #[php(value = "csv")]
    Csv,
    #[php(value = "xls")]
    Xls,
    #[php(value = "xlsx")]
    Xlsx,
    #[php(value = "ods")]
    Ods,
}

impl From<Format> for cellstream::Format {
    fn from(format: Format) -> Self {
        match format {
            Format::Csv => Self::Csv,
            Format::Xls => Self::Xls,
            Format::Xlsx => Self::Xlsx,
            Format::Ods => Self::Ods,
        }
    }
}

impl From<cellstream::Format> for Format {
    fn from(format: cellstream::Format) -> Self {
        match format {
            cellstream::Format::Csv => Self::Csv,
            cellstream::Format::Xls => Self::Xls,
            cellstream::Format::Xlsx => Self::Xlsx,
            cellstream::Format::Ods => Self::Ods,
            // A panic is a PHP `\Error` (§7.3), until the Binding learns it.
            _ => unreachable!("the Core has a File Format without a PHP case"),
        }
    }
}
