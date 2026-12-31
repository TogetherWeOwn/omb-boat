# CI and independent review

Request independent review only after the current pull request head has passed
the `Rust probes / probes` job and every check required for its target branch.
Wait if a required check is missing, queued, running, skipped, cancelled, or
failing.

On GitHub, open the pull request's **Checks** tab for the latest commit. Match
the commit SHA to the PR head, then open the **Rust probes** workflow and its
**probes** job to confirm success and see which crates ran in the locked test
step. Recheck the results for each new head.

Only a reviewer who did not author or contribute to the change can clear that
revision. The reviewer must examine the exact head against the current base,
identify the contributors, exercise the affected behavior, and record the
results and supporting evidence through the authorized review channel.
