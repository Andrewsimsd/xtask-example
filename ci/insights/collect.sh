#!/bin/sh
# Collect both revisions in disposable local clones before writing a paired artifact.
set -eu
fail() { printf 'collect: %s\n' "$1" >&2; exit 2; }
scripts=$(CDPATH= cd -P "$(dirname -- "$0")" && pwd -P)
source_ref=HEAD
target_ref=
output=artifacts
while [ "$#" -gt 0 ]; do
    case $1 in
        -h|--help)
            echo 'Usage: sh ci/insights/collect.sh --target REF [--source HEAD] [--output DIR]'
            echo 'Collect a paired artifact from local Git refs and cached Cargo dependencies.'
            echo 'DIR defaults to artifacts. Render the printed file separately with annotations.sh.'
            exit 0 ;;
        --source|--target|--output)
            [ "$#" -ge 2 ] && [ -n "$2" ] || fail "Missing value for $1"
            case $1 in
                --target) target_ref=$2 ;;
                --source) source_ref=$2 ;;
                --output) output=$2 ;;
            esac
            shift 2 ;;
        *) fail "Unknown argument $1" ;;
    esac
done
[ -n "$target_ref" ] || fail "Supply --target with a local Git ref"
[ ! -L "$output" ] || fail "Refusing a symbolic link as output directory"
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xtask-comparison.XXXXXXXX") || exit 2
temp=
cleanup() {
    if [ -n "$temp" ]; then rm -f -- "$temp"; fi
    rm -rf -- "$scratch"
}
trap cleanup 0
trap 'exit 2' HUP INT TERM

# Keep provider secrets and accidental build flags out of the two analyses.
set -- env -i "PATH=$PATH" "HOME=$HOME" "CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}" \
    "RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}" "TMPDIR=${TMPDIR:-/tmp}" \
    "USERPROFILE=${USERPROFILE:-$HOME}" "APPDATA=${APPDATA:-}" "LOCALAPPDATA=${LOCALAPPDATA:-}" \
    "SYSTEMROOT=${SYSTEMROOT:-}" "PROGRAMFILES=${PROGRAMFILES:-}" \
    "ProgramFiles(x86)=$(printenv 'ProgramFiles(x86)' || :)" "ProgramData=${ProgramData:-${PROGRAMDATA:-}}" \
    "ProgramW6432=${ProgramW6432:-}" "WINDIR=${WINDIR:-}" \
    "COMSPEC=${COMSPEC:-}" "PATHEXT=${PATHEXT:-}" "TEMP=${TEMP:-/tmp}" "TMP=${TMP:-/tmp}" \
    CARGO_NET_OFFLINE=true GIT_TERMINAL_PROMPT=0 GIT_ALLOW_PROTOCOL=file \
    NEXTEST_STATUS_LEVEL=fail NEXTEST_FINAL_STATUS_LEVEL=fail
if [ -n "${RUSTUP_TOOLCHAIN:-}" ]; then set -- "$@" "RUSTUP_TOOLCHAIN=$RUSTUP_TOOLCHAIN"; fi
"$@" sh "$scripts/scan.sh" "$scratch" "$source_ref" "$target_ref" || fail "Comparison scan incomplete"

mkdir -p -- "$output" || exit 2
temp=$(mktemp -- "$output/.comparison.XXXXXXXX") || exit 2
sh "$scripts/xtask.sh" comparison "$scratch" > "$temp" || exit 2
source_id=$(cut -c 1-12 "$scratch/source")
path=$output/comparison-$source_id-${temp##*.}.json
[ ! -e "$path" ] && [ ! -L "$path" ] || fail "Output already exists"
mv -- "$temp" "$path" || exit 2
temp=
printf 'Generated comparison artifact: %s\n' "$path"
