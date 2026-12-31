#!/bin/sh
# Exercise the wrappers in a private directory, outside the checkout.
set -eu
scripts=$(CDPATH= cd -P "$(dirname -- "$0")" && pwd -P)
input='test results.xml'
output='build reports/insight.json'
temp=$(mktemp -d)
cd "$temp"
cleanup() {
    rm -f -- "$input" "$output" original.xml invalid.xml expected.json 'ci report.json'
    if [ -d 'build reports' ]; then rmdir 'build reports'; fi
    cd "$scripts"
    rmdir -- "$temp"
}
trap cleanup 0
trap 'exit 1' HUP INT TERM

cat > "$input" <<'EOF'
<testsuites tests="1" failures="1" errors="0" uuid="example" timestamp="2026-01-01T00:00:00Z" time="0.25">
  <testsuite name="app"><testcase name="regression"><failure/></testcase></testsuite>
</testsuites>
EOF
cp "$input" original.xml
sh "$scripts/nextest-insight.sh" "$input" - > expected.json
grep -q '"result": "FAIL"' expected.json
sh "$scripts/nextest-insight.sh" "$input" "$output"
cmp expected.json "$output"

printf '<broken>' > invalid.xml
if sh "$scripts/nextest-insight.sh" invalid.xml "$output"; then
    echo 'Malformed XML unexpectedly succeeded' >&2
    exit 1
fi
cmp expected.json "$output"
if sh "$scripts/nextest-insight.sh" "$input" "./$input"; then
    echo 'Input was accepted as output' >&2
    exit 1
fi
cmp original.xml "$input"

cat > 'ci report.json' <<'EOF'
{
  "status": "FAILED", "commit": "abc123", "duration_ms": 45,
  "passed": ["audit", "clippy"], "failed": ["deny"],
  "checks": [
    {"name":"audit", "command":"cargo audit", "status":"PASSED", "exit_code":0, "duration_ms":10},
    {"name":"deny", "command":"cargo deny check", "status":"FAILED", "error":"license", "exit_code":4, "duration_ms":20},
    {"name":"clippy", "command":"cargo clippy", "status":"PASSED", "exit_code":0, "duration_ms":15}
  ]
}
EOF
unset XTASK_CI_REPORT
if sh "$scripts/build-insight.sh"; then
    echo 'Missing report path unexpectedly succeeded' >&2
    exit 1
fi
if error=$(XTASK_CI_REPORT='absent report.json' sh "$scripts/build-insight.sh" 2>&1); then
    echo 'Missing CI report unexpectedly succeeded' >&2
    exit 1
fi
printf '%s\n' "$error" | grep -q 'absent report.json'
for kind in audit deny clippy build; do
    script=$scripts/$kind-insight.sh
    sh "$script" --help | grep -q "artifacts/$kind-insight.json"
    XTASK_CI_REPORT=missing.json sh "$script" 'ci report.json' "$output"
    case $kind in
        deny|build) result=FAIL ;;
        *) result=PASS ;;
    esac
    grep -q "\"result\": \"$result\"" "$output"
done
cp "$output" expected.json
if sh "$scripts/audit-insight.sh" invalid.xml "$output"; then
    echo 'Malformed CI report unexpectedly succeeded' >&2
    exit 1
fi
cmp expected.json "$output"
echo 'Insight checks passed'
