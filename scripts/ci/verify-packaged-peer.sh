#!/usr/bin/env bash
# Exercise the extracted CLI in two independent repositories with private state.
set -euo pipefail
report_failure() {
  printf 'packaged peer fixture failed at line %s\n' "$1" >&2
  if [[ -f "${fixture:-}/reading.json" ]]; then cat "$fixture/reading.json" >&2; fi
}
trap 'report_failure "$LINENO"' ERR
[ "$#" -eq 1 ] && [ -x "$1" ] || { echo 'usage: verify-packaged-peer.sh <extracted-brit>' >&2; exit 2; }
binary=$(cd -- "$(dirname -- "$1")" && pwd -P)/$(basename -- "$1")
fixture=$(mktemp -d)
trap 'rm -rf -- "$fixture"' EXIT

for name in ${!GIT_@} ${!EPR_@} ${!BRIT_@}; do unset "$name"; done
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0
export GIT_AUTHOR_NAME='Packaged Brit Fixture' GIT_AUTHOR_EMAIL=smoke@example.invalid
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
export XDG_STATE_HOME="$fixture/state" XDG_CACHE_HOME="$fixture/cache"
platform=$(uname -s)
case "$platform" in
  MINGW*|MSYS*)
    XDG_STATE_HOME=$(cygpath -m "$XDG_STATE_HOME")
    XDG_CACHE_HOME=$(cygpath -m "$XDG_CACHE_HOME")
    ;;
esac

cd -- "$fixture"
"$binary" peer identity key --create --key founding.key
# Separate processes found one checkout and publish one immutable object into the shared store.
founders=()
for i in 1 2 3 4; do
  "$binary" init native --key founding.key --store founding-objects > "found-$i.json" &
  founders+=("$!")
done
for founder in "${founders[@]}"; do wait "$founder"; done
for i in 2 3 4; do cmp found-1.json "found-$i.json"; done
"$binary" init native --key founding.key --store founding-objects > retried.json
cmp found-1.json retried.json
test -s native/.git/brit/founding
test "$(git -C native rev-list --count HEAD)" = 1
"$binary" --compat=git init -b review compat
test "$(git -C compat symbolic-ref HEAD)" = refs/heads/review
test ! -e compat/.git/brit/founding

for repo in consumer library; do
  git init --quiet "$repo"
  git -C "$repo" commit --quiet --allow-empty -m "$repo"
done
# A native tracked reporter runs under CreateProcess on Windows as well as exec on Unix.
cat > reporter.rs <<'RUST'
use std::{env, fs, path::PathBuf};
fn main() {
    let peer = PathBuf::from(env::var_os("BRIT_PEER_ROOT").unwrap());
    for name in ["first", "second"] {
        assert_eq!(fs::read(peer.join(name)).unwrap(), name.as_bytes());
    }
    println!("{}", env::var("PEER_SMOKE_REPORT").unwrap());
}
RUST
reporter=reporter
case "$platform" in MINGW*|MSYS*) reporter=reporter.exe ;; esac
# The MSVC linker can emit sidecars beside the executable. Only the executable
# belongs in the tracked checkout whose cleanliness the receipt attests.
rustc reporter.rs -o "$reporter"
cp "$reporter" "consumer/$reporter"
git -C consumer add -f "$reporter"
case "$platform" in MINGW*|MSYS*) ;; *) git -C consumer update-index --chmod=+x "$reporter" ;; esac
git -C consumer commit --quiet -m 'Track the native check'
test -z "$(git -C consumer status --porcelain)"
for name in first second; do printf '%s' "$name" > "library/$name"; done
git -C library add first second
git -C library commit --quiet -m 'Track both inputs'
peer_path="$fixture/library"
case "$platform" in MINGW*|MSYS*) peer_path=$(cygpath -m "$peer_path") ;; esac
PEER_SMOKE_REPORT=$(jq -cn --arg root "$peer_path" --arg first "$(git -C library rev-parse HEAD:first)" \
  --arg second "$(git -C library rev-parse HEAD:second)" \
  '{loaded:[{path:($root+"/second"),blob:$second},{path:($root+"/first"),blob:$first}]}')
export PEER_SMOKE_REPORT
subject=$(printf '%064d' 1)
consumer=$(git -C consumer rev-parse HEAD)
library=$(git -C library rev-parse HEAD)
test "$consumer" != "$library"

if [[ "$platform" == Linux ]]; then
  # Hold the recorder open across ordinary peer commands on the same checkout.
  mkdir bin
  cat > bin/epr <<'RECORDER'
#!/bin/sh
echo started >> "$SMOKE_CALLS"
while test -f "$SMOKE_HOLD"; do /bin/sleep 0.1; done
RECORDER
  chmod +x bin/epr
  unset CI GITHUB_ACTIONS
  export PATH="$fixture/bin:$PATH" EPR_FEEDBACK_ROOT="$fixture/consumer"
  export SMOKE_HOLD="$fixture/hold" SMOKE_CALLS="$fixture/calls" EPR_FEEDBACK_INVOCATION=initial
  touch "$SMOKE_HOLD"
  timeout 15 "$binary" -C consumer status --no-write
fi

"$binary" -C consumer peer attach ../library >/dev/null
"$binary" -C consumer peer check --peer ../library --subject "$subject" -- "$reporter" > "$fixture/reading.json"
jq -e --arg subject "$subject" '
  .receipt.version == 2 and .receipt.subject == $subject and (.receipt.loaded | map(.path)) == ["first","second"]
' "$fixture/reading.json" >/dev/null
for repo in consumer library; do
  "$binary" -C "$repo" peer status --json > "$fixture/reading.json"
  jq -e --arg a "$consumer" --arg b "$library" '
    .stateRootSource == "xdg" and (.stateRoot | type == "string") and
    .pairs[0].lastCheck.current and (.pairs | length == 1) and
    (.pairs[0].members | all(.available == true) and (map(.commit) | sort) == ([$a, $b] | sort))
  ' "$fixture/reading.json" >/dev/null
done

if [[ "$platform" == Linux ]]; then
  EPR_FEEDBACK_INVOCATION=while-attached timeout 15 "$binary" -C consumer status --no-write
  jq -es 'any(.[]; .invocation == "while-attached" and .claim == "brit/command:status" and .outcome == "passed")' \
    "$XDG_STATE_HOME"/brit/feedback-deferred/*.json >/dev/null
fi

"$binary" -C library peer detach ../consumer >/dev/null
for repo in consumer library; do
  "$binary" -C "$repo" peer status --json | jq -e '.pairs == []' >/dev/null
done
test "$(git -C consumer rev-parse HEAD)" = "$consumer"
test "$(git -C library rev-parse HEAD)" = "$library"
if [[ "$platform" == Linux ]]; then
  test "$(cat "$SMOKE_CALLS")" = started
fi
