#!/bin/bash
# Run from a clean private-repo export with a prepared isolated Cargo cache.
set -euo pipefail
cd "$(dirname "$0")/../../.."
: "${AXON_LAB_CACHE:?Set AXON_LAB_CACHE using setup-offline.sh}"
checks=experiments/axon-mobile/checks
bash "$checks/build.sh" smoke
bash "$checks/build.sh" host
bash "$checks/build.sh" multiproc
bash "$checks/build.sh" model
