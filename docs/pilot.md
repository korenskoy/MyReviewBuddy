# Volunteer pilot

The pilot should tell us whether to prioritize finding the next file to read in
a large PR or making AI-proposed fixes easier to verify and publish. We do not collect
automatic telemetry. Record the observations below locally and share only
aggregate counts and timings. Do not copy PR links, code, comments or token values.

## Check the build

1. On a clean Mac, unzip the Developer ID–signed and notarized app. Open it normally
   with Gatekeeper enabled. Do not remove quarantine or use an override.
2. With a volunteer-approved private test repository, sign in with a scoped token
   and no GitHub CLI session. Open its PR, inspect commits and checks and prepare
   a checkout. Include a fork where the volunteer can edit the head branch.
3. Make and verify a local fix, inspect its exact commit and push only that commit
   to the authorized test branch. Check that the selected commit arrived and no
   other commit did. Record failures separately from the review comparison.

## Compare with the usual review

1. Each volunteer uses Review Buddy and their usual workflow on different PRs of
   similar size and familiarity. Alternate which workflow goes first. Do not
   review the same PR twice for the timing comparison.
2. Start a timer when opening the PR. Stop at the first actionable issue or
   question the reviewer is ready to leave. Exclude greetings and approvals without
   feedback. Mark sessions with no such comment or interruptions separately.
3. Record the provider, model and reasoning effort used for the review. Count findings
   shown, unique findings the volunteer would act on, and findings still unassessed.
   Record sessions where the reviewer skipped AI.
4. For the next two weeks, let volunteers choose their own workflow. Count how
   many volunteers with another eligible PR chose Review Buddy again, and how
   many had that opportunity. Note why they chose or skipped it.

```text
Matched reviews → First meaningful comment → Useful AI findings → Voluntary repeat use
```

Compare paired times for each volunteer and report the median paired difference.
Report the useful-finding fraction and repeat-use fraction with their counts.
Ask whether slow sessions were spent choosing a file or validating a possible
fix. Pick a direction only if the timings, counts and feedback point to the same
problem. If the results disagree or the sample is too small, run another round.
