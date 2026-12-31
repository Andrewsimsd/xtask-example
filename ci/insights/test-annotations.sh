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
cmp "$output/$source_id/xtask-clippy/batches/001.json" "$output/$source_id-2/xtask-clippy/batches/001.json"
grep -q '"severity": "HIGH"' "$output/$source_id/xtask-clippy/annotations/"*.json
sed 's/"success":true/"success":false/' "$input" > "$scratch/broken.json"
expect 2 "$scratch/broken.json" --output "$output"
[ ! -e "$output/$source_id-3" ]
if sh "$scripts/collect.sh" 2>/dev/null; then
    echo 'Missing target unexpectedly accepted' >&2
    exit 1
fi
echo 'Annotation checks passed'
