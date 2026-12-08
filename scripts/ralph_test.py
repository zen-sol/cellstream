"""Checks when scripts/ralph.py waits for the plan's usage to reset."""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ralph import wait_until  # noqa: E402


def info(five_hour, seven_day, status="allowed"):
    return {
        "status": status,
        "resetsAt": 300,
        "unifiedWindows": {
            "five_hour": {"utilization": five_hour, "resetsAt": 100},
            "seven_day": {"utilization": seven_day, "resetsAt": 200},
        },
    }


assert wait_until(info(0.87, 0.62), 0.9) is None
assert wait_until(info(0.9, 0.62), 0.9) == 100
assert wait_until(info(0.5, 0.95), 0.9) == 200
assert wait_until(info(0.95, 0.95), 0.9) == 200
assert wait_until(info(0.5, 0.5, "rejected"), 0.9) == 300
assert wait_until({"status": "allowed"}, 0.9) is None
print("ok")
