# 0009: No on/off comparisons; build straight through to M5

- **Date:** 2026-11-14
- **Status:** accepted

## Context

The spec judges Beacon by running a task set with the tool on and off, and sets two gates: after M1 continue only if median input tokens fall by 20% or more, after M2 only if the fall reaches 30%. The plan stopped at each gate for a report. A full comparison on the ten web tasks is about 60 headless runs (about $45), and those tasks take 6 to 26 turns where real builder runs on monorepo have a median of 81, so a comparison on them would say little about real work.

On 2026-11-14 the user decided: no more on/off comparisons, build the whole plan to the end.

## Decision

- The comparison waves (the old 1.6 and the second comparison in M2) are removed, and work does not stop at the M1 and M2 gates.
- M2 to M5 are split into waves in [build-plan.md](../build-plan.md) and built in order.
- Each wave is accepted on its own checks: the tests on both systems, and a trial on monorepo by hand, reading only.
- `beacon bench` and the task suite stay as they are, for whenever a comparison is wanted.

## Consequences

- Nothing measures whether whole tasks get cheaper. Ranking and budgets are judged by reading answers, not by task cost.
- The ledger (wave 1.5) and the hooks (wave 4.3) become the only evidence of use and of tokens served once Beacon is installed.
- The spec's fallback for a failed M2 gate ("stop building, export the cards as static files") no longer applies.
