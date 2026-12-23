"""Run again the jobs of a GitHub Actions run that never got a runner.

    python scripts/rerun_unstarted.py RUN

Without a free runner GitHub cancels a job that has run no step, and says
"The job was not acquired by Runner of type hosted". This waits for the end
of the run, runs those jobs again and waits for them, up to ROUNDS times. A
job that is red for another reason stays as it is. Exits 1 when a job still
has no runner after the last round. Used by .github/workflows/rerun.yml.
"""

import json
import subprocess
import sys
import time

# A round is ~16 minutes: 15 stay under the 6 hours of a job. On 2026-12-23 five
# were not enough for a macOS job.
ROUNDS = 15
REPO = "repos/{owner}/{repo}"


def gh(*args):
    return subprocess.run(
        ["gh", *args], stdout=subprocess.PIPE, text=True, encoding="utf8", check=True
    ).stdout


def unstarted(job, messages):
    """Whether `job` ended without a runner, from the `messages` of its
    annotations: a job cancelled by hand in the queue has no step either."""
    return (
        job["conclusion"] == "cancelled"
        and not job["steps"]
        and any("not acquired by Runner" in message for message in messages)
    )


def commands(run, waiting, others):
    """The arguments of `gh run rerun`: every waiting job at once when no
    `others` failed, or `--failed` would run those again too; else the first,
    since GitHub takes one rerun at a time."""
    if others:
        return ["run", "rerun", "--job", str(waiting[0]["id"])]
    return ["run", "rerun", run, "--failed"]


def failed_jobs(run):
    """The jobs of the last attempt without a runner, and the other red ones."""
    jobs = [
        json.loads(line)
        for line in gh(
            "api", "--paginate", f"{REPO}/actions/runs/{run}/jobs?per_page=100",
            "--jq", ".jobs[] | {id, name, conclusion, steps}",
        ).splitlines()
    ]
    waiting, others = [], []
    for job in jobs:
        if job["conclusion"] in ("success", "skipped", "neutral"):
            continue
        messages = gh(
            "api", f"{REPO}/check-runs/{job['id']}/annotations", "--jq", ".[].message"
        ).splitlines()
        (waiting if unstarted(job, messages) else others).append(job)
    return waiting, others


def wait(run):
    while gh("api", f"{REPO}/actions/runs/{run}", "--jq", ".status").strip() != "completed":
        time.sleep(60)


def main(args):
    if len(args) != 1:
        sys.exit(__doc__)
    run = args[0]
    for left in range(ROUNDS, -1, -1):
        wait(run)
        waiting, others = failed_jobs(run)
        print(f"no runner: {[job['name'] for job in waiting]}", flush=True)
        print(f"red, left as they are: {[job['name'] for job in others]}", flush=True)
        if not waiting:
            return
        if left:
            gh(*commands(run, waiting, others))
            # The run takes a moment to leave the state `completed`.
            time.sleep(60)
    sys.exit(f"rerun: still no runner after {ROUNDS} rounds")


if __name__ == "__main__":
    main(sys.argv[1:])
