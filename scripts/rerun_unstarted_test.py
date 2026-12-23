"""Checks which jobs `scripts/rerun_unstarted.py` runs again, and how."""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from rerun_unstarted import commands, unstarted  # noqa: E402

NO_RUNNER = ["The job was not acquired by Runner of type hosted even after multiple attempts"]
job = {"id": 7, "name": "macos", "conclusion": "cancelled", "steps": []}

assert unstarted(job, NO_RUNNER)
assert not unstarted(job, [])  # cancelled by hand in the queue
# The copy of a job that waited, after the rerun of another one.
assert unstarted(job, [], {"macos"})
assert not unstarted({**job, "conclusion": "failure"}, [], {"macos"})
assert not unstarted({**job, "steps": [{"name": "Set up job"}]}, NO_RUNNER)
assert not unstarted({**job, "conclusion": "failure"}, NO_RUNNER)
assert commands("9", [job], []) == ["run", "rerun", "9", "--failed"]
assert commands("9", [job], [job]) == ["run", "rerun", "--job", "7"]
print("ok")
