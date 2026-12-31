#!/bin/sh
# Render existing evidence without executing checks or consulting Git.
set -eu
usage() {
    cat <<'EOF'
Usage: sh ci/insights/annotations.sh [INPUT_JSON] [--output DIR]
INPUT_JSON defaults to XTASK_CI_REPORT. DIR defaults to artifacts/insights.
Use XTASK_BIN to select a prebuilt xtask. No credentials or network required.
Exit 0 for pass, 1 for complete reports with blocking findings, 2 on error.
EOF
}
fail() { printf 'annotations: %s\n' "$1" >&2; exit 2; }
scripts=$(CDPATH= cd -P "$(dirname -- "$0")" && pwd -P)
output=artifacts/insights
input=
while [ "$#" -gt 0 ]; do
    case $1 in
        -h|--help) usage; exit 0 ;;
        --output) [ "$#" -ge 2 ] && [ -n "$2" ] || fail "Missing output directory"
            output=$2; shift ;;
        -*) fail "Unknown option $1" ;;
        *) [ -z "$input" ] && [ -n "$1" ] || fail "Expected one JSON artifact"
            input=$1 ;;
    esac
    shift
done
input=${input:-${XTASK_CI_REPORT:-}}
[ -n "$input" ] || fail "Supply an exact JSON path or set XTASK_CI_REPORT"
[ -f "$input" ] && [ -r "$input" ] || fail "Cannot read $input"
[ ! -L "$output" ] || fail "Refusing a symbolic link as output directory"
result=$(sh "$scripts/xtask.sh" annotations "$input" "$output") || exit 2
case $result in
    'PASS '*) status=0 ;;
    'FAIL '*) status=1 ;;
    *) fail "Missing xtask verdict" ;;
esac
printf 'Generated manual request bodies: %s\n' "${result#* }"
exit "$status"
