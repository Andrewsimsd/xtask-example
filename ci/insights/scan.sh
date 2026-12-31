#!/bin/sh
# Private worker for collect.sh. All generated files stay in the supplied scratch directory.
set -eu
scratch=$(CDPATH= cd -P "$1" && pwd -P)
repo=$(pwd -P)
fail() { printf 'scan: %s\n' "$1" >&2; exit 2; }
revision() { git -C "$repo" rev-parse --verify --end-of-options "$1^{commit}"; }
source_ref=$2
target_ref=$3
source_id=$(revision "$source_ref")
target_id=$(revision "$target_ref")
printf '%s\n' "$source_id" > "$scratch/source"
printf '%s\n' "$target_id" > "$scratch/target"
set -- "$CARGO_HOME"/advisory-dbs/advisory-db-*
[ "$#" -eq 1 ] && [ -d "$1/.git" ] || fail "Expected one cargo-deny database. Run cargo deny fetch db"
db=$(CDPATH= cd -P "$1" && pwd -P)

checkout() {
    git clone --quiet --no-hardlinks --no-checkout "$repo" "$1"
    git -C "$1" checkout --quiet --detach "$target_id"
}
checkout "$scratch/baseline"
checkout "$scratch/candidate"
git -C "$scratch/candidate" -c user.name='Local validation' -c user.email=local@invalid \
    merge --no-commit --no-ff --no-edit "$source_id" >&2
git -C "$scratch/candidate" diff --quiet "$target_id" -- \
    ':(glob)**/.cargo/**' ':(glob)**/.config/**' ':(glob)**/rust-toolchain*' \
    ':(glob)**/*clippy.toml' ':(glob)**/*deny.toml' ':(glob)**/audit.toml' \
    || fail "Validation policy changed. Review it separately"

versions() {
    changes=$(git -C "$db" status --porcelain)
    [ -z "$changes" ] || fail "The advisory database has uncommitted changes"
    git -C "$db" rev-parse --verify HEAD
    rustc --version
    cargo --version
    for tool in audit deny clippy nextest llvm-cov; do cargo "$tool" --version; done
}
scan() (
    cd "$scratch/$1"
    evidence=$scratch/$1-results
    mkdir "$evidence"
    export CARGO_TARGET_DIR="$scratch/$1/target"
    [ ! -e target ] && [ ! -L target ] || fail "Unexpected target directory"
    [ -f Cargo.lock ] && [ -f .config/nextest.toml ] && [ ! -L .config ] \
        && [ ! -L .config/nextest.toml ] || fail "Missing Cargo.lock or local Nextest configuration"
    for config in deny.toml .deny.toml .cargo/deny.toml; do
        if [ -f "$config" ]; then
            sed '/^[[:space:]]*#/d' "$config" > "$evidence/policy"
            if grep -Eq 'db-(path|urls)|\\[uU][[:xdigit:]]' "$evidence/policy"; then
                fail "Custom advisory databases are unsupported"
            fi
        fi
    done
    printf 'Checking %s with local Cargo caches\n' "$1" >&2
    versions > "$evidence/versions"
    if [ "$1" = baseline ]; then cp "$evidence/versions" "$scratch/versions"; fi
    cmp "$scratch/versions" "$evidence/versions" || fail "Toolchain or advisory revision changed"

    # xtask checks these three exit codes against complete machine-readable evidence.
    code=0
    cargo audit --json --no-fetch --no-yanked --db "$db" > "$evidence/audit.json" || code=$?
    printf '%s\n' "$code" > "$evidence/audit.status"
    code=0
    cargo deny --format json --offline --locked check all --show-stats 2> "$evidence/deny.jsonl" || code=$?
    printf '%s\n' "$code" > "$evidence/deny.status"
    code=0
    cargo check --release --locked --message-format=json-render-diagnostics > "$evidence/release.jsonl" || code=$?
    printf '%s\n' "$code" > "$evidence/release.status"
    [ "$code" = 0 ] || fail "Release compilation failed"
    code=0
    cargo clippy --locked --workspace --message-format=json -- -W clippy::pedantic > "$evidence/clippy.jsonl" || code=$?
    printf '%s\n' "$code" > "$evidence/clippy.status"
    [ "$code" = 0 ] || fail "Clippy compilation failed"
    xml=target/nextest/ci/junit.xml
    [ ! -e "$xml" ] || fail "Stale JUnit report"
    code=0
    cargo nextest run --locked --workspace --profile ci || code=$?
    printf '%s\n' "$code" > "$evidence/nextest.status"
    [ -f "$xml" ] && [ ! -L "$xml" ] || fail "Missing Nextest evidence"
    mv "$xml" "$evidence/primary.xml"
    html=target/llvm-cov/html/index.html
    [ ! -e "$html" ] || fail "Stale coverage"
    code=0
    cargo llvm-cov nextest --locked --workspace --profile ci --ignore-run-fail --html || code=$?
    printf '%s\n' "$code" > "$evidence/coverage.status"
    [ "$code" = 0 ] || fail "Coverage failed"
    [ -f "$html" ] && [ -s "$html" ] && [ ! -L "$html" ] \
        && [ -f "$xml" ] && [ ! -L "$xml" ] || fail "Missing coverage evidence"
    mv "$xml" "$evidence/coverage.xml"
    git diff --exit-code --quiet || fail "Tracked files changed during validation"
    versions > "$evidence/after"
    cmp "$scratch/versions" "$evidence/after" || fail "Toolchain or advisory revision changed"
)
scan baseline
scan candidate
actual_source=$(revision "$source_ref")
actual_target=$(revision "$target_ref")
[ "$source_id" = "$actual_source" ] && [ "$target_id" = "$actual_target" ] || fail "A selected ref moved"
