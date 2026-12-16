#!/usr/bin/env bash
# Renders every scene of the made-up library into snaps/ (ignored by git).
# Usage: fixtures/snap.sh [scene...]
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build -q
mkdir -p snaps
source fixtures/env
scenes=("$@")
((${#scenes[@]})) || scenes=(grid launcher all search no-results running launching starting first-start android android-stopped failed failed-log load-failed settings game menu uninstall adding review proton)
for scene in "${scenes[@]}"; do
    target/debug/hako --scene "$scene" --settle --size 1180x800 --scale 1.5 --snap "snaps/$scene.png" 2>&1 |
        grep -iE 'error|panic' | grep -v 'ICU4X data error' || true
done
