#!/bin/bash
# Copy only registry indexes and crate archives: never credentials or build output.
set -euo pipefail
cd "$(dirname "$0")/../../.."
repo=$(pwd -P)
source_registry=${1:-${CARGO_HOME:-$HOME/.cargo}}
[[ -d "$source_registry/registry/cache" && -d "$source_registry/registry/index" ]] || {
    echo 'Supply a populated Cargo home (registry/index and registry/cache) as argument.' >&2; exit 2;
}
mkdir -p "$repo/scratch"
cache=$(mktemp -d "$repo/scratch/offline.XXXXXXXX")
mkdir -p "$cache/cargo/registry"
cp -R "$source_registry/registry/index" "$source_registry/registry/cache" "$cache/cargo/registry/"
printf '%s\n' "$cache"
