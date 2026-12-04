#!/usr/bin/env bash
# Regenerate the command reference in contracts/cli.md from the command table.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked -p tursobench-cli
target/debug/tursobench-cli help --markdown > target/cli-reference.md
python3 - <<'PY'
start, end = "<!-- reference:start -->\n", "<!-- reference:end -->"
path = "contracts/cli.md"
text = open(path).read()
a, b = text.index(start) + len(start), text.index(end)
open(path, "w").write(text[:a] + open("target/cli-reference.md").read() + text[b:])
PY
echo "Updated contracts/cli.md"
