#!/usr/bin/env bash
# The command-line tool on the closed 100,000-row compatibility fixture, with
# a private activity store and runtime folder; nothing outside them changes.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
python3 tests/fixtures/generate.py "$work/smoke.db" 100000
if [[ -z ${TURSOBENCH_CLI:-} ]]; then
  cargo build --locked -p tursobench-cli
fi
cli=${TURSOBENCH_CLI:-target/debug/tursobench-cli}
db="$work/smoke.db"
export XDG_STATE_HOME="$work/state" XDG_RUNTIME_DIR="$work/run" TURSOBENCH_SESSION=smoke
mkdir -m 700 "$work/run"
before=$(sha256sum < "$db")

# Runs the CLI and checks its JSON with a Python expression over `out`; the
# exit code must be the expected one (default 0).
expect() {
  local code=$1 test=$2
  shift 2
  set +e
  "$cli" "$@" --format json > "$work/out.json"
  local got=$?
  set -e
  if [[ $got != "$code" ]]; then
    echo "tursobench-cli $* exited $got, expected $code" >&2
    cat "$work/out.json" >&2
    exit 1
  fi
  python3 -c "import json,sys; out=json.load(open(sys.argv[1])); assert $test, out" "$work/out.json"
}

expect 0 'len(out["commands"]) > 30 and out["exit_codes"][7]["name"] == "pending"' help --json
expect 0 '"items" in [o["name"] for o in out["result"]["objects"]]' tables "$db" --kind table
expect 0 'out["result"]["count"] == 100000' count "$db" items
expect 0 'out["result"]["count"] == 20000' count "$db" items --where name:null
expect 0 'out["result"]["rows"] == [[50000]]' query "$db" 'SELECT count(*) FROM items WHERE id % 2 = 0'
expect 0 '[r[0] for r in out["result"]["rows"]] == [99999, 99998, 99997] and out["result"]["next_page"]' \
  rows "$db" items --sort -id --rows 3
page=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["result"]["next_page"])' "$work/out.json")
expect 0 '[r[0] for r in out["result"]["rows"]] == [99996, 99995, 99994]' rows "$db" items --sort -id --rows 3 --after "$page"
expect 0 'out["result"]["row"]["number"] == 4.2' row "$db" items --key id=42
expect 0 'out["result"]["kind"] == "binary" and out["result"]["bytes"] == 3' value "$db" items --key id=1 --column data
expect 4 'out["status"] == "refused"' query "$db" 'DELETE FROM items'
expect 0 'out["result"]["rows"] == 100000 and out["result"]["published"]' export "$db" "$work/items.jsonl" --table items
python3 -c 'import json,sys; lines=open(sys.argv[1]).read().splitlines(); assert len(lines) == 100002 and json.loads(lines[-1])["rows"] == 100000' "$work/items.jsonl"
expect 0 'out["result"]["healthy"]' doctor "$db"
expect 7 'out["result"]["state"] == "pending"' query "$db" 'DELETE FROM items WHERE id = 1' --write --no-wait
expect 0 'len(out["result"]["pending"]) == 1' approvals

after=$(sha256sum < "$db")
[[ $before == "$after" ]] || { echo "the database file changed" >&2; exit 1; }
expect 0 'len(out["result"]["databases"]) == 1' find "$work" --depth 0
echo "CLI SMOKE PASSED"
