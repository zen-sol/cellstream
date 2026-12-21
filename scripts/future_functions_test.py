"""Checks how scripts/future_functions.py compares [MS-XLSX] 2.2.3 with the Core."""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from future_functions import differences  # noqa: E402

SPEC = """2.2.2 Formulas
future-function-list = "_xlfn." ("ACOT")
2.2.3 Functions
The predefined functions ([ISO/IEC29500-1:2016] section 18.17.7) are extended by the following future functions.
Future function
_xlfn._xlws.FILTER
_xlfn.ACOT
ECMA.CEILING
_xlfn.NEWFUNC
The function syntax ([ISO/IEC29500-1:2016] section 18.17.2.4) is extended by changing the function-name rule to:
function-name =
2.2.4 Extensions by Part
2.3 Part Enumerations
_xlfn.LATER
"""

CORE = """pub(super) const WORKSHEET_ONLY: &[&str] = &[
    "FILTER",
];

pub(super) const FUTURE: &[(&str, FunctionPrefix)] = &[
    ("ACOT", FunctionPrefix::Xlfn),
    ("ECMA.CEILING", FunctionPrefix::None),
    ("FILTER", FunctionPrefix::XlfnXlws),
    ("GONE", FunctionPrefix::Xlfn),
];
"""

assert differences(SPEC, CORE) == (["_xlfn.NEWFUNC"], ["_xlfn.GONE"]), differences(SPEC, CORE)
same = CORE.replace("GONE", "NEWFUNC")
assert differences(SPEC, same) == ([], []), differences(SPEC, same)
print("ok")
