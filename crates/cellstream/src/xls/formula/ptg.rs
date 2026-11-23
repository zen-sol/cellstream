//! The first byte of each Ptg ([MS-XLS] 2.5.198.25), for the compiler and
//! the decompiler.

/// 2.5.198.62 `PtgFunc`, without its class.
pub(super) const FUNC: u8 = 0x01;
/// 2.5.198.63 `PtgFuncVar`, without its class.
pub(super) const FUNC_VAR: u8 = 0x02;
/// 2.5.198.76 `PtgName`, without its class.
#[cfg_attr(not(test), expect(dead_code, reason = "decompiler, read from 4.32"))]
pub(super) const NAME: u8 = 0x03;
/// 2.5.198.77 `PtgNameX`, without its class.
#[cfg_attr(not(test), expect(dead_code, reason = "decompiler, read from 4.32"))]
pub(super) const NAME_X: u8 = 0x19;
/// 2.5.198.32 `PtgArray`, without its class.
#[cfg_attr(not(test), expect(dead_code, reason = "decompiler, read from 4.32"))]
pub(super) const ARRAY: u8 = 0x00;
/// 2.5.198.70 `PtgMemArea`, without its class.
#[cfg_attr(not(test), expect(dead_code, reason = "decompiler, read from 4.32"))]
pub(super) const MEM_AREA: u8 = 0x06;
/// 2.5.198.73 `PtgMemNoMem`, without its class.
#[cfg_attr(not(test), expect(dead_code, reason = "decompiler, read from 4.32"))]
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
#[cfg_attr(not(test), expect(dead_code, reason = "decompiler, read from 4.32"))]
pub(super) const ATTR_BAXCEL: u8 = 0x20;
#[cfg_attr(not(test), expect(dead_code, reason = "decompiler, read from 4.32"))]
pub(super) const ATTR_BAXCEL_SEMI: u8 = 0x21;
/// The second byte of `PtgAttrSpace` (2.5.198.38): spaces or line breaks
/// shown.
#[cfg_attr(not(test), expect(dead_code, reason = "decompiler, read from 4.32"))]
pub(super) const ATTR_SPACE: u8 = 0x40;
/// The second byte of `PtgAttrSpaceSemi` (2.5.198.39): both.
#[cfg_attr(not(test), expect(dead_code, reason = "decompiler, read from 4.32"))]
pub(super) const ATTR_SPACE_SEMI: u8 = 0x41;
/// 2.5.198.74 `PtgMissArg`.
pub(super) const MISS_ARG: u8 = 0x16;
/// 2.5.198.84 `PtgRef`, without its class.
pub(super) const REF: u8 = 0x04;
/// 2.5.198.27 `PtgArea`, without its class.
pub(super) const AREA: u8 = 0x05;
/// 2.5.198.86 `PtgRefErr`, without its class.
pub(super) const REF_ERR: u8 = 0x0A;
/// 2.5.198.29 `PtgAreaErr`, without its class.
#[cfg_attr(not(test), expect(dead_code, reason = "decompiler, read from 4.32"))]
pub(super) const AREA_ERR: u8 = 0x0B;
/// 2.5.198.85 `PtgRef3d`, without its class.
pub(super) const REF_3D: u8 = 0x1A;
/// 2.5.198.28 `PtgArea3d`, without its class.
pub(super) const AREA_3D: u8 = 0x1B;
/// 2.5.198.87 `PtgRefErr3d`, without its class.
pub(super) const REF_ERR_3D: u8 = 0x1C;
/// 2.5.198.30 `PtgAreaErr3d`, without its class.
#[cfg_attr(not(test), expect(dead_code, reason = "decompiler, read from 4.32"))]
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
