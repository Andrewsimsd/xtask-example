# Share validation across Bamboo, GitLab CI and local builds

This PR proposes moving duplicated validation logic from Bamboo tasks and
GitLab CI job scripts into the repository. Both providers would share
**one source of truth for CI builds** with separate workflows for strict
branch builds and pull requests.

## Why make this change?

Consider a change to Clippy that enables pedantic lints and treats warnings as
errors. If one job still uses the old flags, two builds of the same commit can
disagree. The [xtask check list](xtask/src/cli.rs) defines the strict build flags.
Reviewers can see the change alongside the code it affects, developers can
reproduce it with `cargo xtask clippy`, and reverting the change restores the
previous rule for both providers.

## What runs where

- **Strict branch builds** run `cargo xtask ci` in a dedicated checkout.
  The command runs all six checks even after a failure. Jobs preserve its
  exit code and publish the report pair it prints, including on failure.
- **Pull requests** use `collect.sh` to run [the PR-specific checks and
  flags](ci/insights/scan.sh) on the target and prospective merge. The
  `annotations.sh --pr` gate verifies both revisions and compares the saved
  results. Require a successful gate and passing `xtask-build` report.
  Separate strict CI or JUnit blockers would also reject inherited issues.
- **Bamboo and GitLab** still manage triggers, job dependencies, agents and
  runners, tool provisioning, secrets and artifact retention.

## Review the example

Run `cargo xtask ci` to see how independent checks affect the build. The
greeting test passes, but the example declares no license in `Cargo.toml`.
That causes `cargo-deny` to fail and the overall command to exit unsuccessfully.

## Proposed rollout

1. Run the existing strict build tasks and xtask side by side on the same known-good
   revision with matching tool versions. Compare commands, check outcomes
   and test totals.
2. Repeat on a revision with a known failing test. Verify both providers mark
   the build failed and retain the report pair identifying that test.
3. Resolve any differences before retiring the duplicated validation steps.
   Keep the previous job configuration available for rollback during rollout.

The README covers [strict branch builds](README.md#strict-branch-builds-in-bamboo-or-gitlab-ci)
and the [PR gate](README.md#generate-bitbucket-reports-for-a-pull-request),
which uses `--pr` to block newly introduced issues. Provider configuration
changes are a separate rollout step.
