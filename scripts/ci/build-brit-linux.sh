#!/usr/bin/env bash
# Both Linux release routes build the same four executables with this recipe.
set -euo pipefail
: "${CARGO_TARGET_DIR:?set an external target directory}"
export RUSTUP_TOOLCHAIN=1.100.0
target=x86_64-unknown-linux-gnu
export CC=gcc-13 CXX=g++-13
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$CC"
export CFLAGS='-march=x86-64-v2'
rust_flags=(-C target-cpu=x86-64-v2)
map_root() {
  local from=$1 to=$2
  if [[ $from != /* || $from == / || $from == *[[:space:]=]* ]]; then
    echo 'Linux release paths must be absolute without whitespace or equals signs' >&2
    exit 2
  fi
  rust_flags+=("--remap-path-prefix=$from=$to")
  CFLAGS+=" -ffile-prefix-map=$from=$to"
}
map_root "$(pwd -P)" /brit/source
map_root "${CARGO_HOME:-$HOME/.cargo}" /brit/cargo
map_root "${RUSTUP_HOME:-$HOME/.rustup}" /brit/rustup
map_root "$CARGO_TARGET_DIR" /brit/target
export CFLAGS_x86_64_unknown_linux_gnu="$CFLAGS"
export CXXFLAGS_x86_64_unknown_linux_gnu="$CFLAGS"
export CC_x86_64_unknown_linux_gnu="$CC" CXX_x86_64_unknown_linux_gnu="$CXX"
unset CARGO_ENCODED_RUSTFLAGS
export RUSTFLAGS="${rust_flags[*]}"
rustc -vV
"$CC" --version
cargo build --locked --profile release-github --target "$target" \
  -p brit-cli --bin brit --bin brit-rebase-retained \
  -p brit-build-ref --bin brit-build-ref -p brit-verify --bin brit-verify \
  --no-default-features --features brit-cli/max-pure
