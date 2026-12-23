"""Run again the jobs of a GitHub Actions run that never got a runner.

    python scripts/rerun_unstarted.py RUN

Without a free runner GitHub cancels a job that has run no step, and says
"The job was not acquired by Runner of type hosted". This waits for the end
of the run, runs those jobs again and waits for them, up to ROUNDS times. A
job that is red for another reason stays as it is. Exits 1 when a job is red
at the end, or still has no runner after the last round: then
.github/workflows/rerun.yml, which uses this, opens an issue.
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
    # GitHub answers 502 now and then, and `wait` asks for hours. Only a read
    # is asked again.
    for left in range(4 if args[0] == "api" else 0, -1, -1):
        done = subprocess.run(["gh", *args], stdout=subprocess.PIPE, text=True, encoding="utf8")
        if done.returncode == 0:
            return done.stdout
        if left:
            time.sleep(30)
    done.check_returncode()


def unstarted(job, messages, known=()):
    """Whether `job` ended without a runner, from the `messages` of its
    annotations: a job cancelled by hand in the queue has no step either.
    `known` are the names seen without a runner in the attempts before: the
    rerun of another job copies this one, without its annotations."""
    return (
        job["conclusion"] == "cancelled"
        and not job["steps"]
        and (
            job["name"] in known
            or any("not acquired by Runner" in message for message in messages)
        )
    )


def commands(run, waiting, others):
    """The arguments of `gh run rerun`: every waiting job at once when no
    `others` failed, or `--failed` would run those again too; else the first,
    since GitHub takes one rerun at a time."""
    if others:
        return ["run", "rerun", "--job", str(waiting[0]["id"])]
    return ["run", "rerun", run, "--failed"]


def failed_jobs(run, known):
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
        (waiting if unstarted(job, messages, known) else others).append(job)
    return waiting, others


def wait(run):
    while gh("api", f"{REPO}/actions/runs/{run}", "--jq", ".status").strip() != "completed":
        time.sleep(60)


def main(args):
    if len(args) != 1:
        sys.exit(__doc__)
    run = args[0]
    known = set()
    for left in range(ROUNDS, -1, -1):
        wait(run)
        waiting, others = failed_jobs(run, known)
        known.update(job["name"] for job in waiting)
        print(f"no runner: {[job['name'] for job in waiting]}", flush=True)
        print(f"red, left as they are: {[job['name'] for job in others]}", flush=True)
        if not waiting:
            sys.exit(1 if others else 0)
        if left:
            gh(*commands(run, waiting, others))
            # The run takes a moment to leave the state `completed`.
            time.sleep(60)
    sys.exit(f"rerun: still no runner after {ROUNDS} rounds")


if __name__ == "__main__":
    main(sys.argv[1:])
