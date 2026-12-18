#!/usr/bin/env bash
# Both Linux publication paths build the committed tree, including from linked worktrees.
set -euo pipefail
: "${CARGO_TARGET_DIR:?set an external target directory}"
image=docker.io/library/rust@sha256:30a9c647e188457aac6e0bd3f9d73ae725dc3f36e57a2808ba3dde653c7c6db8
runtime=${BRIT_CONTAINER_RUNTIME:-}
if [[ -z $runtime ]]; then
  if command -v podman >/dev/null; then runtime=podman; else runtime=docker; fi
fi
case $runtime in
  docker|podman) command -v "$runtime" >/dev/null || { echo "Install Podman or Docker for the pinned Linux build" >&2; exit 1; } ;;
  *) echo "BRIT_CONTAINER_RUNTIME must be podman or docker" >&2; exit 2 ;;
esac
source_sha=$(git rev-parse --verify HEAD)
test "$source_sha" = "${SOURCE_SHA:-$source_sha}"
mkdir -p "$CARGO_TARGET_DIR"
target=$(realpath "$CARGO_TARGET_DIR")
[[ $target != / && $target != "$(pwd -P)" ]] || exit 2
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
# Export only this commit. Do not expose the user's Git configuration, credentials
# or other worktrees to the build. build.rs needs a real HEAD in the container.
git init -q "$stage"
git -C "$stage" fetch -q --depth=1 --no-tags "$PWD" "$source_sha"
GIT_LFS_SKIP_SMUDGE=1 git -C "$stage" checkout -q --detach "$source_sha"
opts=()
if [[ $runtime == podman && $EUID != 0 ]]; then opts+=(--userns=keep-id); fi
echo "Brit Linux source=$source_sha image=$image"
"$runtime" run --rm -i --platform linux/amd64 "${opts[@]}" --user "$(id -u):$(id -g)" \
  -v "$stage:/brit/source:ro,Z" -v "$target:/brit/target:Z" -w /brit/source \
  -e "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-1}" -e "SOURCE_SHA=$source_sha" \
  "$image" bash -seu <<'BUILD'
export HOME=/tmp CARGO_HOME=/tmp/cargo CARGO_TARGET_DIR=/brit/target
export CARGO_REGISTRY_GLOBAL_CREDENTIAL_PROVIDERS=cargo:token CARGO_REGISTRIES_ELOHIM_TOKEN=anonymous
export RUSTUP_TOOLCHAIN=1.100.0 CC=gcc CXX=g++
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=gcc
export CFLAGS='-march=x86-64-v2' CXXFLAGS='-march=x86-64-v2'
export RUSTFLAGS='-C target-cpu=x86-64-v2'
export LC_ALL=C TZ=UTC
test "$(git rev-parse HEAD)" = "$SOURCE_SHA"
SOURCE_DATE_EPOCH=$(git show -s --format=%ct HEAD)
export SOURCE_DATE_EPOCH
rustc -vV
gcc --version
ld --version
cargo build --locked --profile release-github --target x86_64-unknown-linux-gnu \
  -p brit-cli --bin brit --bin brit-rebase-retained \
  -p brit-build-ref --bin brit-build-ref -p brit-verify --bin brit-verify \
  --no-default-features --features brit-cli/max-pure
BUILD
cd "$target/x86_64-unknown-linux-gnu/release-github"
./brit --version | grep -Fx "source HEAD: $source_sha"
sha256sum brit brit-build-ref brit-rebase-retained brit-verify
