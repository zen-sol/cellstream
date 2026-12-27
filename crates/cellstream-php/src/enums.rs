//! The enums of the PHP API (§7).

use ext_php_rs::prelude::*;

/// Adds the enums of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module
        .enumeration::<Format>()
        .enumeration::<SheetVisibility>()
        .enumeration::<PageOrientation>()
        .enumeration::<SheetKind>()
        .enumeration::<UnreadContent>()
        .enumeration::<LossReason>()
        .enumeration::<Database>()
        .enumeration::<ArrayKind>()
        .enumeration::<FormulaErrorReason>()
        .enumeration::<StyleFidelity>()
        .enumeration::<Underline>()
        .enumeration::<Script>()
        .enumeration::<BorderStyle>()
        .enumeration::<DiagonalDirection>()
        .enumeration::<HAlign>()
        .enumeration::<VAlign>()
        .enumeration::<DateOrder>()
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

/// How the pages of a Sheet are printed (§6).
#[php_enum]
#[php(name = "CellStream\\PageOrientation")]
#[derive(Clone, Copy)]
pub enum PageOrientation {
    Portrait,
    Landscape,
}

/// What a Sheet is: only a Worksheet has rows (§6).
#[php_enum]
#[php(name = "CellStream\\SheetKind")]
#[derive(Clone, Copy)]
pub enum SheetKind {
    Worksheet,
    Chartsheet,
    DialogSheet,
    MacroSheet,
    VbModule,
}

/// A kind of content that cellstream does not read (§6).
#[php_enum]
#[php(name = "CellStream\\UnreadContent")]
#[derive(Clone, Copy)]
pub enum UnreadContent {
    Image,
    Chart,
    Comment,
    Macro,
    PivotTable,
    DataValidation,
    ConditionalFormat,
    Table,
    DefinedName,
}

/// What a conversion can lose (§6).
#[php_enum]
#[php(name = "CellStream\\LossReason")]
#[derive(Clone, Copy)]
pub enum LossReason {
    Formula,
    ErrorValue,
    Style,
    MergedRange,
    DocumentProperties,
    Sheet,
    Visibility,
    Character,
}

/// The database that reads the file of `Export::sql` (§6).
#[php_enum]
#[php(name = "CellStream\\Database")]
#[derive(Clone, Copy)]
pub enum Database {
    MySql,
    PostgreSql,
    Sqlite,
}

impl From<Database> for cellstream::export::Database {
    fn from(value: Database) -> Self {
        match value {
            Database::MySql => Self::MySql,
            Database::PostgreSql => Self::PostgreSql,
            Database::Sqlite => Self::Sqlite,
        }
    }
}

/// How an array Formula fills its Cells (§5.2).
#[php_enum]
#[php(name = "CellStream\\ArrayKind")]
#[derive(Clone, Copy)]
pub enum ArrayKind {
    Dynamic,
    Classic,
}

/// Why the text of a Formula was refused (§8.5).
#[php_enum]
#[php(name = "CellStream\\FormulaErrorReason")]
#[derive(Clone, Copy)]
pub enum FormulaErrorReason {
    Syntax,
    UnavailableFunction,
    ArgumentCount,
    UnsupportedReference,
    MissingSheet,
    Unsupported,
}

impl From<cellstream::FormulaErrorReason> for FormulaErrorReason {
    fn from(value: cellstream::FormulaErrorReason) -> Self {
        use cellstream::FormulaErrorReason as Core;
        match value {
            Core::Syntax => Self::Syntax,
            Core::UnavailableFunction => Self::UnavailableFunction,
            Core::ArgumentCount => Self::ArgumentCount,
            Core::UnsupportedReference => Self::UnsupportedReference,
            Core::MissingSheet => Self::MissingSheet,
            Core::Unsupported => Self::Unsupported,
            // `Limit` is always a `LimitExceeded`, which has no reason.
            _ => unreachable!("the Core has a FormulaErrorReason without a PHP case"),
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

from_core!(SheetVisibility {
    Visible,
    Hidden,
    VeryHidden,
});
from_core!(PageOrientation {
    Portrait,
    Landscape
});
from_core!(SheetKind {
    Worksheet,
    Chartsheet,
    DialogSheet,
    MacroSheet,
    VbModule,
});
from_core!(UnreadContent {
    Image,
    Chart,
    Comment,
    Macro,
    PivotTable,
    DataValidation,
    ConditionalFormat,
    Table,
    DefinedName,
});
from_core!(LossReason {
    Formula,
    ErrorValue,
    Style,
    MergedRange,
    DocumentProperties,
    Sheet,
    Visibility,
    Character,
});
from_core!(ArrayKind { Dynamic, Classic });
from_core!(Format {
    Csv,
    Xls,
    Xlsx,
    Ods
});
from_core!(Underline {
    None,
    Single,
    Double,
    SingleAccounting,
    DoubleAccounting,
});
from_core!(Script {
    Baseline,
    Superscript,
    Subscript,
});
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
from_core!(DiagonalDirection { Up, Down, Both });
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

impl ext_php_rs::convert::StubLiteral for SheetVisibility {
    fn stub_literal(&self) -> String {
        match self {
            Self::Visible => "\\CellStream\\SheetVisibility::Visible",
            Self::Hidden => "\\CellStream\\SheetVisibility::Hidden",
            Self::VeryHidden => "\\CellStream\\SheetVisibility::VeryHidden",
        }
        .into()
    }
}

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
    None,
    Single,
    Double,
    SingleAccounting,
    DoubleAccounting,
}

/// The position of the text of a Font above or below its line.
#[php_enum]
#[php(name = "CellStream\\Script")]
#[derive(Clone, Copy)]
pub enum Script {
    Baseline,
    Superscript,
    Subscript,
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

/// Which diagonals of a Cell have a line.
#[php_enum]
#[php(name = "CellStream\\DiagonalDirection")]
#[derive(Clone, Copy)]
pub enum DiagonalDirection {
    /// From the bottom left to the top right corner.
    Up,
    /// From the top left to the bottom right corner.
    Down,
    Both,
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

/// The order of day, month and year in the dates of a csv.
#[php_enum]
#[php(name = "CellStream\\DateOrder")]
#[derive(Clone, Copy)]
pub enum DateOrder {
    DayMonthYear,
    MonthDayYear,
    YearMonthDay,
}

from_core!(DateOrder {
    DayMonthYear,
    MonthDayYear,
    YearMonthDay,
});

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
