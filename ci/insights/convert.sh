#!/bin/sh
# Shared by the five wrappers. Each wrapper supplies its report kind first.
set -eu

kind=$1
shift
root=$(CDPATH= cd -P "$(dirname -- "$0")/../.." && pwd -P)
case $kind in
    nextest)
        default_input=$root/target/nextest/ci/junit.xml
        input_help='target/nextest/ci/junit.xml in the repository'
        ;;
    audit|deny|clippy|build)
        default_input=${XTASK_CI_REPORT-}
        input_help='XTASK_CI_REPORT (the exact .json path printed by cargo xtask ci)'
        ;;
    *) printf 'Unknown insight kind: %s\n' "$kind" >&2; exit 2 ;;
esac

usage() {
    cat <<EOF
Usage: sh ci/insights/$kind-insight.sh [INPUT [OUTPUT_JSON|-]]

  INPUT        $input_help
  OUTPUT_JSON  artifacts/$kind-insight.json in the repository

Custom paths are relative to the calling directory. Use - as the output
to print JSON. A valid report with failures still converts successfully.
EOF
}

fail() {
    printf '%s-insight: %s\n' "$kind" "$1" >&2
    exit 1
}

case ${1-} in
    -h|--help) usage; exit 0 ;;
esac
[ "$#" -le 2 ] || { usage >&2; exit 2; }

input=${1-"$default_input"}
output=${2-"$root/artifacts/$kind-insight.json"}
[ -n "$input" ] || fail "Provide an input file or use $input_help"
[ -f "$input" ] && [ -r "$input" ] || fail "Cannot read input file $input"

convert() {
    cargo run --quiet --locked --manifest-path "$root/xtask/Cargo.toml" -- insight "$kind" "$input"
}

if [ "$output" = - ]; then
    convert
    exit 0
fi

check_output() {
    [ -n "$output" ] || fail "An output path is required"
    [ ! -L "$output" ] || fail "Refusing a symbolic link as output: $output"
    if [ -e "$output" ]; then
        [ -f "$output" ] || fail "Expected a regular file at $output"
        [ ! "$input" -ef "$output" ] || fail "Input and output refer to the same file"
    fi
}

check_output
dir=$(dirname -- "$output")
[ ! -L "$dir" ] || fail "Refusing a symbolic link as output directory: $dir"
mkdir -p -- "$dir"

# Keep the previous file until conversion succeeds. Renaming within the
# destination directory also avoids a cross-filesystem copy.
temp=$(mktemp -- "$dir/.$kind-insight.XXXXXX")
trap 'rm -f -- "$temp"' 0
trap 'exit 1' HUP INT TERM
convert > "$temp"
check_output
mv -f -- "$temp" "$output"
trap - 0 HUP INT TERM
printf 'Generated %s\n' "$output" >&2
