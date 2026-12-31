# CI and independent review

Request independent review manually through T3 only after the current pull
request head has passed the `probes` job in the `Rust probes` workflow and every
check required for its target branch. Wait if a required check is missing,
queued, running, skipped, cancelled, or failing.

On GitHub, open the pull request's **Checks** tab for the latest commit. Match
the commit SHA to the PR head, then open the **Rust probes** workflow and its
**probes** job to confirm success and see which crates ran in the locked test
step. Recheck the results for each new head.

Passing CI makes the revision eligible for review. Approval requires a reviewer
who did not author or contribute to the change. The reviewer must examine the
exact head against the current base, identify the contributors, exercise the
affected behavior, and record the results and supporting evidence through the
authorized review channel.

## Missing-lockfile exercise

For issue #4, a disposable Rust probe without a committed `Cargo.lock` made the
live `probes` job exit 1. No review was requested for that revision.
[GitHub Actions failure](https://github.com/TogetherWeOwn/omb-boat/actions/runs/52913455881/job/163816176295).

Generating the lockfile in an isolated copy let all four probe crates pass
`scripts/check-probes`, including the fixture's single test. The final change
is documentation only. The disposable fixture was removed, and the existing
tests and workflows are the same as on `main`.
