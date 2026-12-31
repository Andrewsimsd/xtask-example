# xtask-example

Use `cargo xtask ci` to run the same six validation checks locally or from
Bamboo and GitLab CI. The [xtask package](xtask/) defines the commands and their
order, then writes a text report for reviewers and JSON for automation.
The [greeting program](src/main.rs) is a small target for the checks.

See the [PR description](PR_DESCRIPTION.md) for the proposal to replace
duplicated Bamboo tasks and GitLab job scripts with this shared command.

## Quick start

With a current stable Rust toolchain, run these commands from the repository
root to list the available checks and try the release check.

```sh
cargo xtask help
cargo xtask check
```

The [Cargo alias](.cargo/config.toml) builds and runs xtask. For example,
`cargo xtask check` is equivalent to
`cargo run --manifest-path xtask/Cargo.toml -- check`.

For the full suite, install Git for source metadata and add the Rust components
and Cargo extensions. Skip `cargo xtask setup` if compatible extensions are
already on your `PATH`.

```sh
rustup component add clippy llvm-tools-preview
cargo xtask setup
cargo xtask ci
```

Installation and advisory database updates need network access. The example
manifest currently declares no license. If `cargo-deny` reports an unlicensed
package, CI still runs the remaining checks, saves the reports and exits with
a failure.

## Commands

| Command | Behavior |
| --- | --- |
| `cargo xtask help` | List commands and checks. Also accepts `-h`, `--help` or no arguments. |
| `cargo xtask setup` | Install `cargo-nextest`, `cargo-llvm-cov`, `cargo-deny` and `cargo-audit` with `cargo install --locked`. |
| `cargo xtask ci` | Run each check once and save text and JSON reports with machine-readable evidence under `artifacts/`. |
| `cargo xtask clean` | Delete saved CI reports and print how many files were removed. |
| `cargo xtask insight [kind] <input>` | Print a Bitbucket Code Insights JSON payload. The default kind is `nextest`. |
| `cargo xtask annotations <input> <output>` | Render a saved artifact. The [shell wrapper](ci/insights/annotations.sh) translates the verdict to an exit code. |
| `cargo xtask comparison <directory>` | Validate the paired scans staged by [collect.sh](ci/insights/collect.sh). |
| `cargo xtask test-results <junit.xml>` | Export validated test totals, failed IDs and available panic sites for local annotations. |

To run one check, use `cargo xtask <name>` or `cargo xtask run <name>`.
For example, `cargo xtask nextest` runs the example's tests. Individual checks
leave the combined CI reports alone.

| Check | What it runs |
| --- | --- |
| `audit` | Check the root `Cargo.lock` against the RustSec advisory database. |
| `deny` | Check advisories, dependency bans, licenses and sources with `cargo-deny`. |
| `check` | Type-check the project with the release profile. |
| `clippy` | Lint the workspace with pedantic lints enabled and warnings treated as errors. |
| `nextest` | Test the workspace with Nextest. The primary CI run selects the `ci` profile. |
| `llvm-cov` | Rerun the tests under coverage and generate HTML, normally at `target/llvm-cov/html/index.html`. CI uses the separate `coverage` profile. |

## Generate Bitbucket annotations locally

Run `cargo xtask ci` once. Give the [offline renderer](ci/insights/annotations.sh)
the exact JSON path it prints, including when a policy check fails. Replace
the example filename below with that path.

```sh
sh ci/insights/annotations.sh artifacts/ci-report-20261228T224438640Z-fcf41defd677.json
```

Alternatively, set `XTASK_CI_REPORT` and omit the argument. Use a POSIX shell
or Git Bash. The wrapper runs the locked xtask offline or uses a prebuilt
binary selected with `XTASK_BIN`. Rendering never reruns CI, reads the
tested source or uploads files. The bundle contains reports and individual
annotation bodies for manual PUT requests. See the [annotation guide](ci/insights/README.md)
for exit codes, optional target comparison and endpoints.

## Run in Bamboo or GitLab CI

1. Give each job a separate checkout. Preinstall compatible versions of Rust,
   Git, Clippy, LLVM tools and the four Cargo extensions on the agent or runner.
   `cargo xtask setup` uses `cargo install --locked` to respect each extension's
   dependency lockfile. The extension versions themselves remain unpinned.
2. Run `cargo xtask ci` from the repository root and propagate its exit code
   to the job. This validates the root project. When changing the automation,
   [test the separate xtask package](#develop-xtask) as well.
3. Configure artifact publication to run even on failure. If xtask printed
   two `Generated report:` paths, publish only that pair. Earlier runs can
   leave other files under `artifacts/`.

## Convert saved results to summary reports

The [shell scripts in `ci/insights/`](ci/insights/) convert saved results into
[Bitbucket Data Center Code Insights reports](https://developer.atlassian.com/server/bitbucket/rest/v1002/api-group-builds-and-deployments/).
They use a POSIX shell, `mktemp` and Cargo to run the
[converter](xtask/src/insight.rs) with `xtask/Cargo.lock`. Git Bash works on
Windows. Conversion runs no checks and performs no upload. These summaries
lack individual diagnostics. Use the [local generator](ci/insights/README.md)
for annotations. Both workflows use the same keys, so choose one report
per check and commit.

| Kind | Script | What the verdict covers |
| --- | --- | --- |
| `nextest` | [nextest-insight.sh](ci/insights/nextest-insight.sh) | Executed tests, with totals, reported skips, duration, run ID and failed test IDs. A run with no executed tests omits the verdict. |
| `audit` | [audit-insight.sh](ci/insights/audit-insight.sh) | The `cargo audit` check. |
| `deny` | [deny-insight.sh](ci/insights/deny-insight.sh) | The `cargo deny` policy check. |
| `clippy` | [clippy-insight.sh](ci/insights/clippy-insight.sh) | The `cargo clippy` lint check. |
| `build` | [build-insight.sh](ci/insights/build-insight.sh) | All CI checks, with counts, failed check names, total duration and commit. |

Nextest reads `target/nextest/ci/junit.xml` by default. Create it with
`cargo xtask ci` or `cargo nextest run --workspace --profile ci`. The other
four scripts require the **exact JSON path printed by this CI run**. Supply
it as the first argument or set `XTASK_CI_REPORT`. An argument takes precedence.

```sh
sh ci/insights/nextest-insight.sh
sh ci/insights/deny-insight.sh "build reports/ci-report-example.json" "reports/deny.json"
sh ci/insights/clippy-insight.sh "$XTASK_CI_REPORT" -
```

Each script writes `artifacts/<kind>-insight.json` by default. Pass both paths
to choose an output file, or use `-` as the second argument for stdout.
Defaults are relative to the repository. Custom paths are relative to the
calling directory. Each script accepts `--help`.

Audit, deny and Clippy each use their own verdict, command, duration and
first diagnostic, with exit code and tool version when available. These
shell summaries omit individual advisory and lint counts. Review
diagnostics for sensitive information before publishing to pull requests.
A valid failure produces `FAIL` and a successful conversion. Invalid input
leaves any previous output intact. `cargo xtask clean` preserves these payloads.

### Optional Bamboo summary example

Use a fresh checkout for each build. From the repository root, save the
current run's stdout in the validation task and return the original CI status.

```sh
set -eu
mkdir -p target
status=0
cargo xtask ci > target/xtask-ci.log || status=$?
cat target/xtask-ci.log
exit "$status"
```

Configure a Bamboo final task to run in the same checkout even when validation
fails. Configure authentication separately on the agent. Set
`BITBUCKET_REPORTS_URL` to the reports endpoint for the tested commit, following
[Atlassian's CI guide](https://developer.atlassian.com/server/bitbucket/tutorials-and-examples/code-insights-tutorial/).

```text
https://<bitbucket>/rest/insights/latest/projects/<projectKey>/repos/<repositorySlug>/commits/<commitId>/reports
```

The final task selects the saved report once. It publishes each successful
conversion under a distinct stable key, so one missing input cannot cause
an older payload to be uploaded.

```sh
set -eu
XTASK_CI_REPORT=$(sed -n 's/^Generated report: \(.*\.json\)$/\1/p' target/xtask-ci.log)
: "${XTASK_CI_REPORT:?No JSON report from this build}"
export XTASK_CI_REPORT
status=0
for kind in nextest audit deny clippy build; do
    if sh "ci/insights/$kind-insight.sh"; then
        curl --fail --silent --show-error --request PUT \
          --header 'Content-Type: application/json' \
          --data-binary "@artifacts/$kind-insight.json" \
          "$BITBUCKET_REPORTS_URL/xtask-$kind" || status=1
    else
        status=1
    fi
done
exit "$status"
```

## CI reports

`cargo xtask ci` prints a summary and the paths of the new reports. A typical
pair looks like this.

```text
artifacts/ci-report-20261228T224438640Z-fcf41defd677.txt
artifacts/ci-report-20261228T224438640Z-fcf41defd677.json
```

The filenames share a UTC start time with millisecond precision and the first
12 hexadecimal characters of the commit, or `unknown` if Git cannot resolve it.
If either path is taken, both names get the same suffix, starting at `-2`.

### Read the results

Both reports summarize the tests that ran and list only final failures.
For example, a suite with 4,999 passing tests and one failure might produce
these lines in the text report.

```text
Nextest      4999 of 5000 tests passed
  FAILED     0.010 s  sample tests::greeting (2 attempts)
```

- **Overall status** is `PASSED` or `FAILED`. The top-level `passed` and `failed`
  arrays list check names. Each entry in `checks` records the command,
  exit code, duration in milliseconds and any error.
- **Test counts** come from the primary run identified by `nextest.run_id`.
  `nextest.total` combines `nextest.passed` and `nextest.failed`. Each test
  counts once, using its final outcome after retries. Skips are excluded, and
  `nextest.reported_skipped` counts only skips present in the XML.
- **Failures** appear in `nextest.tests`, sorted by binary and test name.
  Each entry records the ID, `FAILED` status, duration in seconds when
  available, and attempt count. Execution errors count as failures. The
  array is empty if every test that ran passed.
- **Annotation evidence** appears under `evidence` in JSON. Version 1 records
  audit results, deny diagnostics and category counts, Clippy messages and
  completion, verified panic sites and the separate coverage test run.
  Preserve this JSON file for later rendering. Older summaries alone lack
  sufficient evidence.
- **Build metadata** includes the full Git commit, branch,
  working tree state, `Cargo.lock` Git blob ID, package versions, host and tool
  versions at the start of the run. A dirty tree means the commit alone cannot
  reproduce the tested source. Unavailable tool versions appear as `null`.

CI returns a nonzero exit code if a check fails, test evidence is missing or
invalid, or the reports cannot be written. Missing test evidence produces
`"nextest": null`. A failed test run with valid evidence retains its results.

### How CI collects test results

The [Nextest CI profile](.config/nextest.toml) disables fail-fast and writes
`target/nextest/ci/junit.xml` relative to the workspace root. xtask clears
the previous file and reads the new results before coverage reruns the tests.
Coverage writes `target/nextest/coverage/junit.xml`. CI checks that the
test counts and failure IDs agree and the HTML report was regenerated.
CI limits per-test console output to failures during both runs. Standalone
`cargo xtask nextest` uses the usual Nextest output settings.

**Use separate checkouts for concurrent CI jobs.** The intermediate JUnit
file is shared within a checkout even when jobs set different values of
`CARGO_TARGET_DIR`.

```mermaid
flowchart TD
    A["Capture source and tool versions"] --> B["Audit, deny, release check and Clippy"]
    B --> C["Run Nextest with the ci profile"]
    C --> D{"Valid JUnit results?"}
    D -->|Yes| E["Record test results and run ID"]
    D -->|No| F["Fail the check and mark results unavailable"]
    E --> G["Run coverage separately"]
    F --> G
    G --> H["Validate coverage XML and fresh HTML"]
    H --> I["Write text and JSON reports"]
    I --> J["Render manual PUT bodies from saved JSON"]
```

### Clean up reports

`cargo xtask clean` removes matching report files directly under `artifacts/`,
including partial pairs and the legacy `ci-report.txt` and `ci-report.json`.
A missing directory is fine. Cleanup preserves unrelated files, subdirectories,
links, Cargo builds, Nextest XML, coverage and installed tools. It refuses to
follow a symlink or Windows junction at `artifacts/`.

## Develop xtask

The root project and xtask have separate manifests. CI targets the root project.
Run both test suites explicitly when changing the automation.

```sh
cargo test --all-features
cargo test --manifest-path xtask/Cargo.toml --all-features
cargo fmt --manifest-path xtask/Cargo.toml --all -- --check
cargo clippy --manifest-path xtask/Cargo.toml --all-targets --all-features -- -D warnings -W clippy::pedantic
sh ci/insights/test-annotations.sh
```

Run `sh ci/insights/test-insights.sh` separately to exercise all five scripts
from a temporary directory. It checks input selection, paths with spaces,
stdout, preservation on error and protection against overwriting the input.

### Navigate the code

Build the documentation for both binaries, including their internal functions.

```sh
cargo doc --all-features --no-deps --document-private-items
cargo doc --manifest-path xtask/Cargo.toml --all-features --no-deps --document-private-items
```

Open the paths printed by Cargo or add `--open` to either command. With the
default target directories, the example starts at
`target/doc/xtask_example/index.html` and xtask at
`xtask/target/doc/xtask/index.html`. Follow the **See also** links from
[`cli::parse`](xtask/src/cli.rs) to [`runner::run`](xtask/src/runner.rs).
For report changes, start with [`nextest::parse`](xtask/src/nextest.rs),
[`Report::write`](xtask/src/report.rs) and
[`artifacts::write_pair`](xtask/src/artifacts.rs).

### Add a check

Add a `Check::new` entry to `CHECKS` in [`cli.rs`](xtask/src/cli.rs) with a
short name, one-line description and the arguments following `cargo`. Its
position sets the CI order and the order in help. Both standalone command
forms recognize it automatically. For an external Cargo subcommand, add its
package to `TOOLS` in [`runner.rs`](xtask/src/runner.rs) for installation and
version reporting. Update the [CLI test](xtask/tests/cli.rs), add regression
coverage and update the command table.

The root example has no dependencies. xtask uses `roxmltree` for Nextest JUnit
XML, `serde` and `serde_json` for Cargo metadata and JSON reports, `jiff`
for UTC timestamps and `sha2` for stable annotation IDs. See [STYLE.md](STYLE.md) for conventions and
[AGENTS.md](AGENTS.md) for the full validation checklist.
