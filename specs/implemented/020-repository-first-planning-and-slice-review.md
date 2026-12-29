# Spec 020: Keep plans in scope and replan between slices

**Status:** Complete

## Goal

Apply the same rule to Spec Loop and to the projects where it runs. Make the
smallest complete change by improving what already works. Tune the prompts
and add one stage to the existing implementation loop.

## 1. Keep plans in scope

Start with the target repository’s existing behavior, code, tools and tests.
Plan only what the selected spec and applicable repository instructions
require, including preserving existing behavior outside the change.

Reject unnecessary parallel implementations, redesigns and invented acceptance
criteria. If a proposed addition is not explicitly requested, explain which
requirement the existing approach cannot meet and why the addition is needed.

The plan reviewer reports unjustified scope expansion as a finding even when
the plan covers every requested outcome. When the evidence establishes the
finding, the auditor marks it `supported` and `required`. The plan author
removes the excess and work that depends solely on it, then the plan goes
through fresh review. A plan, finding or
generated test cannot create a requirement.

## 2. Replan between slices

Implement one coherent slice at a time. Run the existing checks, review,
audit and repair loop for that slice. Review its outcome and regressions in
earlier work. Later requirements are due in their own slices. A later slice
may change earlier code while preserving required behavior.

**After slice approval, if another slice remains, run the existing planning
loop for that next slice before implementing it.** PlanAuthor checks the
actual code and tests, reuses what earlier slices delivered and revises the
next slice as needed. Independently review that slice plan even if unchanged.
Keep any plan repairs within the same slice. Implement it only after approval.

Keep the plan locked at its existing path. During implementation only
PlanAuthor may edit the next slice’s body during replanning and its repairs.
Restore the lock before review and on every exit. Reject a moved plan or
changes to the spec, shared text, headings, slice order or other slices.
Preserve edits and stop on an integrity violation.

Use the existing `###` headings under `## Slices` in order, ignoring fenced
examples. If the plan lacks usable slices, direct the user to
`--plan --spec ID` before implementation or repair.

The last review covers the entire spec, including for a single slice. Repair
integration gaps through the existing loop with the plan locked. Only full
approval permits completion actions, archival and continuation.

## Starting a run

The first implementer inspects the current workspace and reports which
consecutive slices are already complete. Start with the first slice if none
are complete. Otherwise replan the first incomplete slice before continuing,
or run checks and full review if all are complete.

Keep the current slice in memory for this run only. After interrupted planning
the user can review and fix the plan with `--plan --spec ID`. Preserve existing
CLI modes, role limits, backends and configuration.

## Acceptance tests

Use the existing fake agents and temporary projects.

1. Plan review returns `issues` for an unnecessary parallel implementation
   and an invented acceptance criterion. The audit marks both findings
   `supported` and `required`. Verify automatic repair and fresh review.
   Retain the same work when explicitly required.
2. A failed check or required finding keeps A current. Unfinished B alone
   does not justify a finding against A. After A passes, revise B to reuse
   A’s work. Exercise B-only plan repair and independent approval before
   implementation. Review C’s plan even when unchanged.
3. Reject moves, changes outside B, changes to slice boundaries or order,
   and edits by other roles. Cover fenced headings and unusable plans.
4. Start with A complete and B partial. Preserve B’s edits and replan B.
   Cover fresh and fully implemented workspaces, interruption, role limits
   and unchanged plan-only, review-first and dry-run behavior.
5. Catch a regression in A during B. Repair an integration gap before
   completion runs once. A single slice needs no intermediate planning.

Update the README workflow and run `make check` for the implementation.
