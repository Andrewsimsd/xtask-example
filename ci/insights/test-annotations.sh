#!/bin/sh
# Render an artifact away from the checkout and check the script's exit contract.
set -eu
scripts=$(CDPATH= cd -P "$(dirname -- "$0")" && pwd -P)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' 0
trap 'exit 1' HUP INT TERM

expect() {
    expected=$1
    shift
    actual=0
    sh "$scripts/annotations.sh" "$@" || actual=$?
    if [ "$expected" != "$actual" ]; then
        printf 'Expected status %s, got %s\n' "$expected" "$actual" >&2
        exit 1
    fi
}

input="$scratch/moved CI.json"
output="$scratch/request bodies"
source_id=0123456789abcdef0123456789abcdef01234567
cat > "$input" <<EOF
{
  "commit":"$source_id", "dirty":false, "tools":{"cargo":"1.0"},
  "status":"FAILED", "failed":["clippy"],
  "passed":["audit","deny","check","nextest","llvm-cov"],
  "checks":[
    {"name":"audit","status":"PASSED","exit_code":0,"error":null},
    {"name":"deny","status":"PASSED","exit_code":0,"error":null},
    {"name":"check","status":"PASSED","exit_code":0,"error":null},
    {"name":"clippy","status":"FAILED","exit_code":0,"error":"unused"},
    {"name":"nextest","status":"PASSED","exit_code":0,"error":null},
    {"name":"llvm-cov","status":"PASSED","exit_code":0,"error":null}
  ],
  "nextest":{"run_id":"one","total":1,"passed":1,"failed":0,"reported_skipped":0,"tests":[]},
  "evidence":{
    "version":1,"panic_sites":{},
    "audit":{"database":{"advisory-count":1,"last-commit":null},"lockfile":{"dependency-count":1},
             "warnings":{},"vulnerabilities":{"count":0,"found":false,"list":[]}},
    "deny":[{"type":"summary","fields":{"advisories":{"errors":0,"warnings":0},
       "bans":{"errors":0,"warnings":0},"licenses":{"errors":0,"warnings":0},"sources":{"errors":0,"warnings":0}}}],
    "clippy":[{"reason":"compiler-message","message":{"level":"warning","message":"unused",
       "code":{"code":"dead_code"},"location":["src/lib.rs",7],"context":"fn example() {}"}},
       {"reason":"build-finished","success":true}],
    "coverage":{"run_id":"two","total":1,"passed":1,"failed":0,"reported_skipped":0,"tests":[]}
  }
}
EOF
unset XTASK_CI_REPORT
expect 2
expect 2 "$scratch/absent"
expect 0 --help
XTASK_CI_REPORT=missing expect 1 "$input" --output "$output"
XTASK_CI_REPORT=$input expect 1 --output "$output"
cmp "$output/$source_id/manifest.json" "$output/$source_id-2/manifest.json"
grep -q '"mode": "strict"' "$output/$source_id/manifest.json"
grep -q '"publication_key": "xtask-strict-build"' "$output/$source_id/manifest.json"
cmp "$output/$source_id/xtask-clippy/batches/001.json" "$output/$source_id-2/xtask-clippy/batches/001.json"
grep -q '"severity": "HIGH"' "$output/$source_id/xtask-clippy/annotations/"*.json
sed 's/"success":true/"success":false/' "$input" > "$scratch/broken.json"
expect 2 "$scratch/broken.json" --output "$output"
[ ! -e "$output/$source_id-3" ]

# PR jobs must supply both expected commit IDs and a verified paired artifact.
target_id=abcdef0123456789abcdef0123456789abcdef01
pair="$scratch/paired input.json"
empty='{"count":0,"findings":[]}'
common='"tests":1,"passed":1'
completion='"release":0,"clippy":0,"coverage":0,"audit":0,"deny":0,"nextest":0,"html_bytes":999'
warning='{"check":"clippy","kind":"CODE_SMELL","blocking":true,"identity":["dead_code","unused"],"message":"unused"}'
cat > "$pair" <<EOF
{
  "comparison_version":2,"source":"$source_id","target":"$target_id",
  "tools":{"database":"$source_id","cargo":"1","rustc":"1","cargo audit":"1","cargo deny":"1",
           "cargo clippy":"1","cargo nextest":"1","cargo llvm-cov":"1"},
  "baseline":{$common,"completion":{$completion,"primary_id":"a","coverage_id":"b"},
    "tools":{"audit":$empty,"deny":$empty,"nextest":$empty,"clippy":{"count":1,"findings":[$warning]}}},
  "candidate":{$common,"completion":{$completion,"primary_id":"c","coverage_id":"d"},
    "tools":{"audit":$empty,"deny":$empty,"nextest":$empty,"clippy":{"count":1,"findings":[$warning]}}}
}
EOF
out="$scratch/PR reports"
expect 2 --pr "$source_id" "$target_id" "$input" --output "$out"
expect 2 --pr "$target_id" "$source_id" "$pair" --output "$out"
expect 2 --pr abc "$target_id" "$pair" --output "$out"
XTASK_CI_REPORT=$pair expect 2 --pr "$source_id" "$target_id" --output "$out"
[ ! -e "$out" ]
expect 0 --pr "$source_id" "$target_id" "$pair" --output "$out"
grep -q '"mode": "pr"' "$out/$source_id/manifest.json"
grep -q '"publication_key": "xtask-build"' "$out/$source_id/manifest.json"
grep -q '"result": "PASS"' "$out/$source_id/xtask-build/report.json"
grep -q '"severity": "LOW"' "$out/$source_id/xtask-clippy/annotations/"*.json
sed '/"candidate"/,$s/unused/unused_new/g' "$pair" > "$scratch/new.json"
expect 1 "$scratch/new.json" --pr "$source_id" "$target_id" --output "$out"
grep -q '"result": "FAIL"' "$out/$source_id-2/xtask-build/report.json"
grep -q 'Introduced.*unused_new' "$out/$source_id-2/xtask-clippy/report.json"
grep -q '"severity": "HIGH"' "$out/$source_id-2/xtask-clippy/annotations/"*.json
expect 0 "$pair" --output "$out"
grep -q '"mode": "review"' "$out/$source_id-3/manifest.json"
grep -q '"publication_key": null' "$out/$source_id-3/manifest.json"
if sh "$scripts/collect.sh" 2>/dev/null; then
    echo 'Missing target unexpectedly accepted' >&2
    exit 1
fi
echo 'Annotation checks passed'
