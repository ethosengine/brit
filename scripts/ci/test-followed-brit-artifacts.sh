#!/usr/bin/env bash
# Execute the followed-release workflow's shell steps with local build/forge fixtures.
set -euo pipefail
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
workflow="$script_dir/../../.github/workflows/brit-build-artifacts.yml"
fixture=$(mktemp -d)
trap 'rm -rf -- "$fixture"' EXIT
for name in ${!GIT_@}; do unset "$name"; done
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME='Brit Fixture' GIT_AUTHOR_EMAIL=fixture@example.invalid
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
mkdir -p "$fixture/bin" "$fixture/source/scripts/ci"
test -x "$script_dir/build-brit-linux.sh"
cp "$script_dir/build-brit-linux.sh" "$fixture/source/scripts/ci/"
git -C "$fixture/source" init -q --initial-branch=main
git -C "$fixture/source" commit -qm fixture --allow-empty
export SOURCE_SHA
SOURCE_SHA=$(git -C "$fixture/source" rev-parse HEAD)
export CARGO_TARGET_DIR="$fixture/target" GITHUB_RUN_ID=1 GITHUB_RUN_ATTEMPT=1
export FIXTURE_ROOT="$fixture"
export GH_REPO=fixture/brit SOURCE_RUN=42 SOURCE_ATTEMPT=2
export BRIT_CONTAINER_RUNTIME=podman
cat > "$fixture/bin/podman" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
[[ "$1" == run && " $* " == *" --platform linux/amd64 "* ]]
[[ "$*" =~ docker.io/library/rust@sha256:[0-9a-f]{64} ]]
[[ "$*" == *"$CARGO_TARGET_DIR:/brit/target:Z"* ]]
[[ "${FIXTURE_IMAGE_FAIL:-0}" = 0 ]] || exit 42
# Execute the real command list with a fake cargo and no host toolchain requirement.
sed 's|CARGO_TARGET_DIR=/brit/target|CARGO_TARGET_DIR="$FIXTURE_ROOT/target"|; /^rustc -vV$/d; /^gcc --version$/d; /^ld --version$/d' | bash -seu
SH
cat > "$fixture/bin/cargo" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
[[ " $* " == *" --target x86_64-unknown-linux-gnu "* ]]
out="$CARGO_TARGET_DIR/x86_64-unknown-linux-gnu/release-github"
mkdir -p "$out"
while [ "$#" -gt 0 ]; do
  if [ "$1" = --bin ]; then
    shift
    printf '#!/bin/sh\nprintf "source HEAD: %%s\\n" "$SOURCE_SHA"\n' > "$out/$1"
    chmod +x "$out/$1"
  fi
  shift
done
SH
cat > "$fixture/bin/gh" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
if [ "$1" = api ]; then
  [ "${FIXTURE_API_FAIL:-0}" = 0 ] || exit 1
  test "$4" = 'repos/fixture/brit/actions/runs/42/attempts/2/jobs?per_page=100'
  jq -s . "$FIXTURE_ROOT/jobs.json"
  exit
fi
case "$1 $2" in
  'release create')
    for arg in "$@"; do
      case "$arg" in artifacts/*) test -f "$arg"; echo "$arg" >> "$FIXTURE_ROOT/uploaded" ;; esac
    done ;;
  'release view')
    [ "$#" -gt 3 ] || exit 1
    case "$*" in *isDraft*) echo true ;; *) wc -l < "$FIXTURE_ROOT/uploaded" ;; esac ;;
  'release edit') test -s "$FIXTURE_ROOT/uploaded" ;;
  *) exit 1 ;;
esac
SH
chmod +x "$fixture/bin/"*
export PATH="$fixture/bin:$PATH"
step() {
  awk -v wanted="$1" '
    /^      - / { active = index($0, wanted) > 0; body = 0 }
    active && /^        run: \|/ { body = 1; next }
    body { sub(/^          /, ""); print }
  ' "$workflow" > "$fixture/step.sh"
  test -s "$fixture/step.sh"
  bash "$fixture/step.sh"
}
cd "$fixture/source"
for jobs in '[]' '[{"name":"Tests pass","conclusion":"failure"}]' \
  '[{"name":"Tests pass","conclusion":"cancelled"}]' \
  '[{"name":"Tests pass","conclusion":"skipped"}]' \
  '[{"name":"Tests pass","conclusion":null}]' \
  '[{"name":"Tests pass","conclusion":"success"},{"name":"Tests pass","conclusion":"success"}]'; do
  printf '{"jobs":%s}\n' "$jobs" > "$fixture/jobs.json"
  if step "Require the triggering run's Tests pass verdict"; then
    echo 'missing, ambiguous or unsuccessful verdict accepted' >&2; exit 1
  fi
done
printf invalid > "$fixture/jobs.json"
if step "Require the triggering run's Tests pass verdict" 2>/dev/null; then
  echo 'malformed verdict accepted' >&2; exit 1
fi
printf '%s\n' '{"jobs":[{"name":"cargo-deny-advisories","conclusion":"failure"}]}' \
  '{"jobs":[{"name":"Tests pass","conclusion":"success"}]}' > "$fixture/jobs.json"
if FIXTURE_API_FAIL=1 step "Require the triggering run's Tests pass verdict"; then
  echo 'unavailable verdict accepted' >&2; exit 1
fi
step "Require the triggering run's Tests pass verdict"
if FIXTURE_IMAGE_FAIL=1 step 'Build the followed executables'; then
  echo 'unavailable image did not stop the build' >&2; exit 1
fi
test ! -d "$fixture/target/x86_64-unknown-linux-gnu"
step 'Build the followed executables'
step 'Verify and checksum the source-pinned bytes'
step 'Stage and publish the source build prerelease'
printf '%s\n' artifacts/SHA256SUMS artifacts/brit artifacts/brit-build-ref artifacts/brit-rebase-retained artifacts/brit-verify > "$fixture/expected"
sort "$fixture/uploaded" > "$fixture/actual"
cmp "$fixture/expected" "$fixture/actual"
printf corrupt >> artifacts/brit-rebase-retained
if (cd artifacts && sha256sum -c SHA256SUMS) > /dev/null 2>&1; then
  echo 'corrupt retained helper accepted' >&2; exit 1
fi
echo 'followed release: four built, checksummed and uploaded executables; corruption refused'
