# Sourced by scripts/bench, scripts/fuzz and scripts/php when they run from
# Git Bash on Windows.

# in_wsl DIR BODY [ARG...]: copies the working tree with rsync (untracked
# files included, what .gitignore ignores left out, and so .git and corpus/)
# to ~/DIR in Ubuntu 24.04 under WSL2 and runs there the bash BODY, in DIR,
# with the ARGs as "$@" and the tree on Windows in $src. It does not return.
#
# One run in WSL at a time, scripts/check --linux included: two of them ran
# out of memory, and two worktrees would rsync over the same ~/DIR. The
# lock is wsl_lock, which BODY inherits.
wsl_lock='
  exec 9>/tmp/cellstream-wsl.lock
  flock -n 9 || { echo "waiting for another check in WSL" >&2; flock 9; }
'

in_wsl() {
  local dir=$1 body=$2
  shift 2
  # shellcheck disable=SC2016 # expanded by the bash inside WSL
  local linux=$wsl_lock'
    set -eu
    src=$(wslpath "$1")
    dir=$2
    shift 2
    mkdir -p "$dir"
    # After the transfer, so that the delete honours the .gitignore files sent.
    rsync -a --delete-after --exclude=/.git --exclude=/corpus \
      --filter=":- .gitignore" "$src/" "$dir/"
    cd "$dir"
  '"$body"
  MSYS_NO_PATHCONV=1 exec wsl.exe -d Ubuntu-24.04 --cd '~' \
    --exec bash -lc "$linux" _ "$(pwd -W)" "$dir" "$@"
}
