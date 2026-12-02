//! `CellStream\Sheet` (§7): a Sheet chosen on a Reader.

use ext_php_rs::flags::ClassFlags;
use ext_php_rs::prelude::*;

use crate::enums::SheetVisibility;

/// Adds the classes of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module.class::<Sheet>()
}

/// A Sheet of a Workbook open for Streaming Read.
#[php_class]
#[php(name = "CellStream\\Sheet")]
#[php(flags = ClassFlags::Final)]
pub struct Sheet {
    name: String,
    index: usize,
    visibility: SheetVisibility,
}

impl Sheet {
    /// The Sheet `info`, at `index` among the Sheets of the Workbook.
    pub fn new(info: &cellstream::SheetInfo, index: usize) -> Self {
        Self {
            name: info.name().to_owned(),
            index,
            visibility: info.visibility().into(),
        }
    }
}

#[php_impl]
impl Sheet {
    /// The name of the Sheet.
    #[php(getter)]
    fn get_name(&self) -> String {
        self.name.clone()
    }

    /// The 0-based position among the Sheets of the Workbook.
    #[php(getter)]
    fn get_index(&self) -> i64 {
        i64::try_from(self.index).unwrap_or(i64::MAX)
    }

    /// Whether the Sheet shows in the tabs.
    #[php(getter)]
    fn get_visibility(&self) -> SheetVisibility {
        self.visibility
    }
}
