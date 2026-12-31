//! The first byte of each Ptg ([MS-XLS] 2.5.198.25), its class and the bits
//! of a `ColRelU`, for the compiler and the decompiler.

/// The `ptg` of a Ptg without a class, in 7 bits: the eighth is reserved
/// and ignored (2.5.198.58 `PtgExp`, 2.5.198.92 `PtgTbl`).
pub(super) const UNCLASSED: u8 = 0x7F;
/// The `ptg` of a Ptg with a class, without it.
pub(super) const TYPE: u8 = 0x1F;
/// The bits of the class (2.5.198.44 `PtgDataType`) in the first byte.
pub(super) const CLASS: u8 = 0x60;
/// The class reference.
pub(super) const CLASS_REFERENCE: u8 = 0x20;
/// The class value.
pub(super) const CLASS_VALUE: u8 = 0x40;
/// The class array.
pub(super) const CLASS_ARRAY: u8 = 0x60;

/// The column of a 2.5.51 `ColRelU`, bits 0–13.
pub(super) const COLUMN: u16 = 0x3FFF;
/// `colRelative`, bit 14 of a `ColRelU`.
pub(super) const COLUMN_RELATIVE: u16 = 0x4000;
/// `rowRelative`, bit 15 of a `ColRelU`.
pub(super) const ROW_RELATIVE: u16 = 0x8000;

/// 2.5.198.58 `PtgExp`, alone in the `rgce` of a Cell of a shared Formula.
pub(in crate::xls) const EXP: u8 = 0x01;
/// 2.5.198.92 `PtgTbl`, alone in the `rgce` of a Cell of a data table.
pub(in crate::xls) const TBL: u8 = 0x02;
/// 2.5.198.62 `PtgFunc`, without its class.
pub(super) const FUNC: u8 = 0x01;
/// 2.5.198.63 `PtgFuncVar`, without its class.
pub(super) const FUNC_VAR: u8 = 0x02;
/// 2.5.198.76 `PtgName`, without its class.
pub(super) const NAME: u8 = 0x03;
/// 2.5.198.77 `PtgNameX`, without its class.
pub(super) const NAME_X: u8 = 0x19;
/// 2.5.198.32 `PtgArray`, without its class.
pub(super) const ARRAY: u8 = 0x00;
/// The first byte of the [MS-XLS] 2.5.198.112 `SerAr` types:
/// 2.5.198.116 `SerNum`, 2.5.198.117 `SerStr`, 2.5.198.113 `SerBool` and
/// 2.5.198.114 `SerErr`.
pub(super) const SER_NUM: u8 = 0x01;
pub(super) const SER_STR: u8 = 0x02;
pub(super) const SER_BOOL: u8 = 0x04;
pub(super) const SER_ERR: u8 = 0x10;
/// 2.5.198.70 `PtgMemArea`, without its class.
pub(super) const MEM_AREA: u8 = 0x06;
/// 2.5.198.73 `PtgMemNoMem`, without its class.
pub(super) const MEM_NO_MEM: u8 = 0x08;
/// 2.5.198.71 `PtgMemErr`, without its class.
pub(super) const MEM_ERR: u8 = 0x07;
/// 2.5.198.72 `PtgMemFunc`, without its class.
pub(super) const MEM_FUNC: u8 = 0x09;
/// 2.5.198.67 `PtgIsect`.
pub(super) const ISECT: u8 = 0x0F;
/// 2.5.198.94 `PtgUnion`.
pub(super) const UNION: u8 = 0x10;
/// 2.5.198.83 `PtgRange`.
pub(super) const RANGE: u8 = 0x11;
/// 2.5.198.50 `PtgElfLel` and the other labels of the natural language
/// Formulas, told apart by their second byte.
pub(super) const ELF: u8 = 0x18;
/// 2.5.198.36 `PtgAttrIf`, 2.5.198.35 `PtgAttrGoto` and the other
/// `PtgAttr` tokens, told apart by their second byte.
pub(super) const ATTR: u8 = 0x19;
/// The second byte of `PtgAttrSemi` (2.5.198.37): `bitSemi`.
pub(super) const ATTR_SEMI: u8 = 0x01;
/// The second byte of `PtgAttrIf`: `bitIf`.
pub(super) const ATTR_IF: u8 = 0x02;
/// The second byte of `PtgAttrChoose` (2.5.198.34): `bitChoose`.
pub(super) const ATTR_CHOOSE: u8 = 0x04;
/// The second byte of `PtgAttrGoto`: `bitGoto`.
pub(super) const ATTR_GOTO: u8 = 0x08;
/// The second byte of `PtgAttrSum` (2.5.198.41): `bitSum`.
pub(super) const ATTR_SUM: u8 = 0x10;
/// The second byte of `PtgAttrBaxcel` (2.5.198.33), without and with
/// `bitSemi`: the result goes to a variable of a macro sheet.
pub(super) const ATTR_BAXCEL: u8 = 0x20;
pub(super) const ATTR_BAXCEL_SEMI: u8 = 0x21;
/// The second byte of `PtgAttrSpace` (2.5.198.38): spaces or line breaks
/// shown.
pub(super) const ATTR_SPACE: u8 = 0x40;
/// The second byte of `PtgAttrSpaceSemi` (2.5.198.39): both.
pub(super) const ATTR_SPACE_SEMI: u8 = 0x41;
/// Where the spaces of a `PtgAttrSpace` go (2.5.198.40 `PtgAttrSpaceType`):
/// before a Ptg, before the `(` of a parenthesis or before a `)`. The type of
/// the line breaks is the one after that of the spaces.
pub(super) const SPACE_BEFORE: u8 = 0;
pub(super) const SPACE_OPEN: u8 = 2;
pub(super) const SPACE_CLOSE: u8 = 4;
/// 2.5.198.74 `PtgMissArg`.
pub(super) const MISS_ARG: u8 = 0x16;
/// 2.5.198.84 `PtgRef`, without its class.
pub(super) const REF: u8 = 0x04;
/// 2.5.198.27 `PtgArea`, without its class.
pub(super) const AREA: u8 = 0x05;
/// 2.5.198.88 `PtgRefN`, without its class.
pub(super) const REF_N: u8 = 0x0C;
/// 2.5.198.31 `PtgAreaN`, without its class.
pub(super) const AREA_N: u8 = 0x0D;
/// 2.5.198.86 `PtgRefErr`, without its class.
pub(super) const REF_ERR: u8 = 0x0A;
/// 2.5.198.29 `PtgAreaErr`, without its class.
pub(super) const AREA_ERR: u8 = 0x0B;
/// 2.5.198.85 `PtgRef3d`, without its class.
pub(super) const REF_3D: u8 = 0x1A;
/// 2.5.198.28 `PtgArea3d`, without its class.
pub(super) const AREA_3D: u8 = 0x1B;
/// 2.5.198.87 `PtgRefErr3d`, without its class.
pub(super) const REF_ERR_3D: u8 = 0x1C;
/// 2.5.198.30 `PtgAreaErr3d`, without its class.
pub(super) const AREA_ERR_3D: u8 = 0x1D;
/// 2.5.198.26 `PtgAdd`, the first value operator.
pub(super) const ADD: u8 = 0x03;
/// 2.5.198.90 `PtgSub`.
pub(super) const SUB: u8 = 0x04;
/// 2.5.198.75 `PtgMul`.
pub(super) const MUL: u8 = 0x05;
/// 2.5.198.45 `PtgDiv`.
pub(super) const DIV: u8 = 0x06;
/// 2.5.198.82 `PtgPower`.
pub(super) const POWER: u8 = 0x07;
/// 2.5.198.43 `PtgConcat`.
pub(super) const CONCAT: u8 = 0x08;
/// 2.5.198.69 `PtgLt`.
pub(super) const LT: u8 = 0x09;
/// 2.5.198.68 `PtgLe`.
pub(super) const LE: u8 = 0x0A;
/// 2.5.198.56 `PtgEq`.
pub(super) const EQ: u8 = 0x0B;
/// 2.5.198.64 `PtgGe`.
pub(super) const GE: u8 = 0x0C;
/// 2.5.198.65 `PtgGt`.
pub(super) const GT: u8 = 0x0D;
/// 2.5.198.78 `PtgNe`, the last value operator.
pub(super) const NE: u8 = 0x0E;
/// 2.5.198.95 `PtgUplus`.
pub(super) const UPLUS: u8 = 0x12;
/// 2.5.198.93 `PtgUminus`.
pub(super) const UMINUS: u8 = 0x13;
/// 2.5.198.81 `PtgPercent`.
pub(super) const PERCENT: u8 = 0x14;
/// 2.5.198.80 `PtgParen`.
pub(super) const PAREN: u8 = 0x15;
/// 2.5.198.89 `PtgStr`.
pub(super) const STR: u8 = 0x17;
/// 2.5.198.57 `PtgErr`.
pub(super) const ERR: u8 = 0x1C;
/// 2.5.198.42 `PtgBool`.
pub(super) const BOOL: u8 = 0x1D;
/// 2.5.198.66 `PtgInt`.
pub(super) const INT: u8 = 0x1E;
/// 2.5.198.79 `PtgNum`.
pub(super) const NUM: u8 = 0x1F;
