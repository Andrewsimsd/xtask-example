# Local Bitbucket Code Insights annotations

Generate JSON for **manual publication** to Bitbucket Data Center 10.2.
The renderer reads one saved JSON artifact. No Bitbucket client, credentials
or Bamboo connection are required.

## Collect once, render offline

Run [`cargo xtask ci`](../../README.md#quick-start) at the project root. Each
task contributes evidence during its normal execution. Keep the exact
`Generated report:` JSON path printed by that run, even if a policy check
failed. A CI failure remains a CI failure independently of rendering.

Use a POSIX shell or Git Bash on Windows. Substitute your real filename.

```sh
sh ci/insights/annotations.sh "artifacts/ci-report-20261228T224438640Z-fcf41defd677.json"
```

Alternatively set `XTASK_CI_REPORT` to that path and omit the argument.
An explicit path takes precedence. [annotations.sh](annotations.sh) delegates
JSON validation and generation to [xtask](../../xtask/src/annotations.rs)
through [xtask.sh](xtask.sh). The default uses Cargo with `--locked --offline`
and the dependencies already cached during CI.

For a separate machine, copy those two shell scripts, the saved JSON and
a trusted xtask binary built for that machine. Set `XTASK_BIN` to its absolute
path. This mode requires no Cargo, Git, JUnit files or project checkout.

```sh
cargo build --manifest-path xtask/Cargo.toml --locked --release
XTASK_BIN="$PWD/xtask/target/release/xtask" sh ci/insights/annotations.sh "$XTASK_CI_REPORT"
```

Use `xtask.exe` on Windows and adjust the binary path for a custom Cargo
target directory. CI reports predating [evidence version 1](../../xtask/src/evidence.rs)
are rejected.

| Exit | Renderer result |
| --- | --- |
| 0 | Complete bundle with a passing build verdict. |
| 1 | Complete bundle with blocking findings. Review and upload the failing results too. |
| 2 | Missing or invalid input, incomplete analysis or rendering error. Do not reuse an older bundle. |

## Optional target comparison

For regression-aware verdicts, collect a **paired artifact** instead of
combining independent CI reports. This step needs Git, a shell, `mktemp` and the
[Rust tools](../../README.md#quick-start). The normal strict CI workflow
does not need this step.

Prepare Cargo dependencies for the selected revisions. Refresh the RustSec
database before comparing branches. The following preparation commands may
access the network.

```sh
cargo fetch --locked
cargo fetch --manifest-path xtask/Cargo.toml --locked
cargo deny fetch db
```

Use one clean RustSec Git cache under `CARGO_HOME/advisory-dbs/advisory-db-*`.
The default Cargo home is `~/.cargo`. The generator uses this same snapshot for
audit and deny and records the revision. Cargo runs offline with locked
dependencies. Audit uses `--no-fetch --no-yanked` to avoid refreshing a
separate registry index. Keep the [regular strict CI checks](../../README.md#commands)
for the full registry policy.

```sh
sh ci/insights/collect.sh --source <source-ref> --target <target-ref>
sh ci/insights/annotations.sh <printed-comparison-json-path>
```

Substitute local branch names, locally available remote-tracking refs or
commit IDs. Refresh your refs yourself and select the actual PR target.
The collector neither fetches refs nor discovers PRs. Uncommitted edits
are excluded. The selected commits need a root `Cargo.lock` and the
[`ci` Nextest profile](../../.config/nextest.toml).

**Run only trusted code or use an isolated environment without secrets.**
Compiling and testing a revision executes its code. Temporary clones protect
your checkout from merge conflicts but provide no security sandbox.

The collector saves versioned target and merge findings together under
`artifacts/comparison-*.json`. Exit 0 means collection completed. Apply
the renderer's verdict separately. Exit 2 means collection failed. Keep
both kinds of input artifact until publication is complete.

## Generated bundle

The printed directory defaults to `artifacts/insights/<source-sha>/`.
Use `--output <directory>` to change the parent. A repeat run gets a numeric
suffix and a fresh directory. The generator stages all files before making
the bundle available.

```text
manifest.json
xtask-clippy/report.json
xtask-clippy/annotations/<externalId>.json
xtask-clippy/batches/001.json
...
```

`manifest.json` records the source, optional target, tool versions, verdicts
and annotation counts. Strict CI bundles include the working tree status and
primary Nextest run ID. **Check `dirty` before publication.** Modified sources
can differ from the recorded commit and inline locations are omitted.
Paired bundles include the common advisory revision. Each of `xtask-audit`, `xtask-deny`,
`xtask-clippy`, `xtask-nextest` and `xtask-build` has a report. Annotation
files exist only for current findings. The build aggregates the four
individual verdicts without duplicating inline comments. Compilation and
coverage must complete before a bundle can be generated.

## Manual PUT requests

Use the [Data Center 10.2 Code Insights endpoints](https://developer.atlassian.com/server/bitbucket/rest/v1002/api-group-builds-and-deployments/).
Choose your own HTTP client and authenticated connection. Use JSON request
bodies and `Content-Type: application/json`. Review diagnostics for sensitive
information. Confirm that the source hash is still the PR head and the target
is still current. Regenerate if either changed.

For each report key, let `R` be the following URL with values substituted.
Use the **source commit** from the manifest, including for a prospective merge.

```text
https://<bitbucket>/rest/insights/latest/projects/<projectKey>/repos/<repositorySlug>/commits/<source-sha>/reports/<key>
```

| Order | Request | Body |
| --- | --- | --- |
| 1 | `PUT R` | `<key>/report.json` |
| 2 | `DELETE R/annotations` | Empty. Clear previous annotations even when the new count is zero. |
| 3 | `PUT R/annotations/<externalId>` | The matching `<key>/annotations/<externalId>.json` object. Repeat for each file. |

Alternatively, replace step 3 with one `POST R/annotations` per
`<key>/batches/*.json` in numeric order. Each batch contains at most 100
annotations in an `annotations` array. Choose one approach per run. IDs
are deterministic, messages are limited to 2,000 UTF-8 bytes and generation
stops above 1,000 annotations per report. Check the server's configured
limits and verify each response and final count. A partial upload may leave
stale or incomplete results. Reapply the complete set, clearing old annotations
first. Upload `xtask-build` last and keep merges gated during manual updates.

## How results are classified

[collect.sh](collect.sh) runs [scan.sh](scan.sh) in a restricted environment.
The worker creates private local clones. It evaluates
the target and a noncommitting merge of the source
into that target. Both runs use the same tools, fresh build directories and
advisory revision. A missing target, merge conflict, moved ref, changed tool
or database version, or changed validation configuration stops comparison.

```mermaid
flowchart TD
    A["cargo xtask ci"] --> B["Versioned CI JSON"]
    C["collect.sh scans target and merge"] --> D["Paired comparison JSON"]
    B --> E{"Complete evidence?"}
    D --> E
    E -->|No| F["Stop without a new bundle"]
    E -->|Yes| G["annotations.sh writes local PUT bodies"]
```

[diagnostics.rs](../../xtask/src/annotations/diagnostics.rs) extracts individual findings from tool
output. [output.rs](../../xtask/src/annotations/output.rs) matches occurrences per identity. If
one issue disappears while a different one appears, the total can remain
unchanged while the report fails. Resolved items count in the report and
receive no annotation on the new commit.

| Key | Evidence and identity |
| --- | --- |
| `xtask-audit` | Audit JSON. Advisory ID or warning category, crate, version and source. Vulnerabilities block. |
| `xtask-deny` | Deny JSON diagnostics and all four category summaries. Matches use affected crates, diagnostic codes, RustSec IDs, rejected SPDX identifiers and messages as applicable. Errors block. |
| `xtask-clippy` | Cargo compiler messages and successful build completion. Rule, message and available source context. Paired scans also match enclosing functions when identifiable. Warnings block. Line numbers are excluded. |
| `xtask-nextest` | Final failed binary and test IDs from fresh JUnit output. The [comparison collector](../../xtask/src/annotations/collect.rs) calls [`nextest::read`](../../xtask/src/nextest.rs) directly to validate totals and failure IDs. |
| `xtask-build` | Aggregate findings and verdict across all tools, following a successful release check and verified HTML coverage run. |

Only a complete scan may classify nonzero tool exits as findings. Clippy
collects warnings before applying the warnings-as-errors policy. The
standalone command keeps `-D warnings`. A completed Clippy or coverage
command can exit 0 while its recorded check fails because of findings. Nextest
exit 100 requires failed tests. Coverage uses `--ignore-run-fail` solely to
finish generating HTML. Its independent test report must have a different
run ID and agree on totals and failed IDs. Missing evidence, execution
errors, inconsistent counts or zero tests abort the run. Registry index
failures also stop generation, including warnings that prevent cargo-deny
from checking for yanked crates.

With a target, existing findings receive **LOW** severity. Introduced
blocking findings receive **HIGH** and fail the report even outside the
diff. New advisory or policy warnings remain visible at **MEDIUM** when
the tool treats them as nonblocking. Without a target the same severity
rules apply to all current findings. Verified Clippy spans and unambiguous
test panic sites can carry a path and line. Other annotations omit the
location. A changed snippet, message or function name can change identity.
Function matching uses rustfmt-style indentation and single-line headers.
For ambiguous scopes it falls back to the file and source snippet.
Identical diagnostics in indistinguishable contexts are matched by count.

## Optional merge settings

No server configuration is changed. If adopting these files as merge gates,
review [Bitbucket's merge checks](https://confluence.atlassian.com/bitbucketserver102/checks-for-merging-pull-requests-1791787746.html).
Under **Repository Settings → Code Insights**, require a passing report
for each of the five keys. For `xtask-clippy` optionally block **HIGH** annotations
on changed lines. Keep annotation blocking off for audit, deny, Nextest
and build. Their report verdicts cover dependencies, tests and findings
outside the diff. Lower thresholds could block unrelated existing issues.

Manual publication cannot prove a build completed or prevent stale server
results. Keep successful-build requirements in place until a trusted PR job
validates both refs and verifies publication. If automating later, require
that regression-aware PR job, propagate analysis and publication failures,
and avoid a separate strict JUnit blocker for the same PR. Keep
`cargo xtask ci` strict for main builds. The existing [shell wrappers](convert.sh)
still produce summary reports and do not generate annotations.

Run `cargo test --manifest-path xtask/Cargo.toml --all-features` from the
repository root for policy and evidence tests. Run
`sh ci/insights/test-annotations.sh` for the [offline shell fixtures](test-annotations.sh).
