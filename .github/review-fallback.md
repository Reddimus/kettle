# Review fallback (maintainers)

Greptile automatically reviews ready PRs and new pushes; automatic CodeRabbit
open/push reviews are disabled to avoid duplicate comments.

## How automatic fallback works

- When Greptile's authenticated GitHub App posts an exhausted-credits refusal on
  a default-branch PR (not generic timeouts, errors, or in-progress summaries),
  the **Review fallback** workflow records the current head commit and adds the
  `review:greptile-quota-fallback` label to request CodeRabbit.
- Deduplication relies on GitHub comment visibility, and every event reconciles
  full PR state. Once Greptile completes a review on the current head, fallback
  cancels and removes the label.

## Maintainer notes

- **Verify the commit SHA before merging:** `review:greptile-quota-fallback`
  tracks a request, not completion on the latest push.
- **Failed delivery or rate limit:** Check the latest PR status comments and
  re-run **Review fallback** in GitHub Actions with the PR number (newer
  Greptile completions suppress stale retries).
- **Dashboard-only quota exhaustion:** If Greptile only shows credit exhaustion
  in its web dashboard, confirm it there and comment `@coderabbitai full review`
  on the PR manually (no paid overages are enabled).
- Keep `statusCommentsEnabled` and **Post Status Comments** enabled on Greptile
  so summary footers and credit refusals stay machine-readable.

Test workflow state logic locally with
`node --test .github/scripts/review-fallback.test.cjs`.
