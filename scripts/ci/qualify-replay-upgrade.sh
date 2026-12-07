#!/usr/bin/env bash
# Exercise recovery against an archived journal on a disposable, isolated filesystem.
set -euo pipefail
old=$(realpath "$1")
new=$(realpath "$2")
fixture=$(realpath "$3")
mountpoint -q "$fixture"
test "$(findmnt -n -o FSTYPE --target "$fixture")" = tmpfs
test "$(( $(stat -f -c '%b' "$fixture") * $(stat -f -c '%S' "$fixture") ))" -le 134217728
test -z "$(ls -A "$fixture")"
export GIT_CONFIG_NOSYSTEM=1 HOME="$fixture/home" XDG_CONFIG_HOME="$fixture/home"
export GIT_AUTHOR_NAME='Brit qualification' GIT_AUTHOR_EMAIL='brit@example.invalid'
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
mkdir "$HOME"
for action in abort continue; do
    git init -q -b topic "$fixture/$action"
    cd "$fixture/$action"
    echo base > file
    git add file
    git commit -qm base
    git switch -qc upstream
    echo upstream > file
    git commit -qam upstream
    git switch -q topic
    echo topic > file
    git commit -qam topic
    original=$(git rev-parse HEAD)
    if "$old" rebase upstream; then echo 'expected a conflict' >&2; exit 1; fi
    test -f .git/brit-rebase/state.json
    "$new" rebase --status
    if [[ $action == abort ]]; then
        fallocate -l "$(( $(stat -f -c '%a' .) * $(stat -f -c '%S' .) ))" "$fixture/filler"
        if "$new" rebase --abort >"$TMPDIR/abort.stdout" 2>"$TMPDIR/abort.stderr"; then
            echo 'expected abort to run out of space' >&2; exit 1
        fi
        cat "$TMPDIR/abort.stderr" >&2
        grep -Ei 'disk is full|No space left|0 bytes available after reservations' "$TMPDIR/abort.stderr"
        rm -- "$fixture/filler"
        "$new" rebase --abort
        test "$(git rev-parse HEAD)" = "$original"
        test "$(cat file)" = topic
    else
        echo resolved > file
        "$new" rebase --stage -- file
        "$new" rebase --continue
        test "$(git rev-parse HEAD^)" = "$(git rev-parse upstream)"
        test "$(git show HEAD:file)" = resolved
    fi
    test -z "$(git status --porcelain)"
done
