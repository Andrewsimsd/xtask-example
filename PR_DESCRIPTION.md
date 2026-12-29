# Use one validation command for Bamboo, GitLab CI and local builds

This PR proposes replacing the validation commands duplicated in Bamboo tasks
and GitLab CI job scripts with `cargo xtask ci`. The Rust code in the repository
would become **one source of truth for CI builds** across both providers.

## Why make this change?

Consider a change to Clippy that enables pedantic lints and treats warnings as
errors. If one job still uses the old flags, two builds of the same commit can
disagree. With xtask, the flags live in the [check list](xtask/src/cli.rs).
Reviewers can see the change alongside the code it affects, developers can
reproduce it with `cargo xtask clippy`, and reverting the change restores the
previous rule for both providers.

## What runs where

- **xtask** owns the checks, their order, command arguments, pass criteria and
  reports. It runs all six checks even after a failure and returns a nonzero
  exit code when validation fails. The reports record the commit, tool versions,
  check outcomes, test totals and failed tests.
- **Bamboo and GitLab** still manage triggers, job dependencies, agents and
  runners, tool provisioning, secrets and artifact retention. Each job would
  run the shared command in its own checkout, preserve the exit code and publish
  the two report files printed by that run, including on failure.

## Review the example

Run `cargo xtask ci` to see how independent checks affect the build. The
greeting test passes, but the example declares no license in `Cargo.toml`.
That causes `cargo-deny` to fail and the overall command to exit unsuccessfully.

## Proposed rollout

1. Run the existing tasks and xtask side by side on the same known-good
   revision with matching tool versions. Compare commands, check outcomes
   and test totals.
2. Repeat on a revision with a known failing test. Verify both providers mark
   the build failed and retain the report pair identifying that test.
3. Resolve any differences before retiring the duplicated validation steps.
   Keep the previous job configuration available for rollback during rollout.

This PR supplies the shared command and [integration instructions](README.md#run-in-bamboo-or-gitlab-ci).
The provider configuration changes are a separate rollout step.
