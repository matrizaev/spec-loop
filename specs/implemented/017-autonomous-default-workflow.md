# Spec 017: Autonomous Default Workflow

**Status:** Complete

## Goal

Make a bare `spec-loop` invocation run the complete specification queue
autonomously. It must select the next eligible spec, create and approve a plan
when the configured plan is missing, implement the spec, run checks and review
until approval, apply configured completion behavior, and continue through
subsequent eligible specs without requiring the user to invoke separate
planning and implementation commands.

## Existing behavior

- A bare `spec-loop` selects one spec in implementation mode, requires its plan
  to exist, and exits after one spec.
- Missing implementation plans fail with instructions to run an explicit
  plan-only command.
- `--plan` runs only plan authoring and review.
- `--review` starts with checks and review instead of implementation.
- `--continue` extends an explicitly selected workflow to later specs.

## Requirements

### Default lifecycle

- Treat an invocation without `--plan`, `--review`, or `--spec` as the
  autonomous workflow. Selecting the next eligible spec and continuing through
  the queue are defaults in this mode; `--continue` is not required.
- Presentation-only options such as `--dry-run`, `--verbose`, and `--color` do
  not change the autonomous mode.
- For each selected spec, resolve the same configured plan path and protected
  inputs used by the existing planning and implementation workflows.
- If the plan does not exist, run the existing plan-author and independent
  plan-review loop until a plan is approved and exists on disk.
- Plan existence is the approval convention: if the plan already exists, treat
  it as the approved implementation input and do not revise it merely because
  autonomous mode selected the spec. Explicit `--plan` remains the revision
  mechanism.
- After plan readiness, run the existing implementation, configured checks,
  implementation review, finding audit/repair, archival, and lifecycle-action
  behavior without changing those stage contracts.
- On approved completion, continue to the next eligible spec in configured
  order. Track completed spec IDs for the duration of the run so a spec cannot
  be selected repeatedly when archival is disabled.
- Rediscover eligible specs after each completed spec rather than commit to a
  fixed startup queue. Apply the configured ordering to each new snapshot, and
  permit a newly added lower-sorted spec to become next. Suppress only IDs
  completed during the current run.
- An empty queue is a successful no-op. Stop successfully and report that no
  eligible specifications are available when no initial or subsequent spec is
  found.
- A failed planning stage, blocked role, failed integrity check, failed
  configured action, cancellation, invalid configuration, or exhausted
  configured role limit stops the run immediately. Do not silently skip the
  affected spec or report partial completion as successful.

### Mode boundaries

- Preserve explicit `--plan` as a plan-only operation. It must not start
  implementation.
- Preserve explicit `--review` as a check-and-review-first operation. It must
  not create a missing plan or start implementation before checks. A missing
  plan remains an error in review-only mode. Review-first entry applies only to
  the initially selected spec. If that spec is approved and `--continue` selects
  a later spec, the later spec enters the normal implementation/autonomous
  lifecycle: use its existing plan or create and approve a missing plan, then
  implement it. A clean review continuation therefore reviews the first spec
  without invoking implementation for it, but does invoke the normal lifecycle
  for subsequent specs.
- Preserve explicit `--spec ID` selection and strict `selection = "next"` and
  `selection = "any"` semantics. Invoking a specific spec without `--continue`
  processes only that spec; a missing plan is created and approved before
  implementation.
- Preserve `--continue` for explicit modes and invocations that name a
  starting spec. It remains compatible when combined with the autonomous
  default, where it is accepted as a redundant compatibility no-op.
- Keep `--dry-run` free of agent calls, configured command execution, and
  filesystem mutation. In autonomous dry-run mode, enumerate a point-in-time
  snapshot of the currently eligible queue. For each spec, show its ID, source
  path, whether planning will run, resolved plan path, archive destination,
  configured checks/actions, and continuation order.
- Validate all resolved resources for every spec in the dry-run snapshot. Fail
  closed on invalid configuration or resources instead of reporting the
  snapshot as ready. The snapshot does not reserve specs or guarantee that the
  live queue remains unchanged.

### State and integrity

- Planning and implementation must be phases of one Spec Loop run and retain a
  single protected-input lifecycle and run-log directory.
- After PlanAuthor creates or revises a plan, capture or refresh integrity data
  before implementation begins. Reuse the normal selected-spec and selected-plan
  protection rules and continue accepting unrelated ordinary workspace work.
- Preserve the existing read-only guarantees: implementation, implementation
  review, and audit roles must not edit the selected spec or approved plan.
  Explicitly configured lifecycle actions retain their existing narrow
  permissions.
- Planning, implementation, checks, review, and completion output must identify
  the active spec and stage so multi-spec progress is unambiguous.
- Do not carry a role continuation, typed response, repair feedback, or
  approval from one spec into another. Reset per-spec phase state while sharing
  only the run-level resources and completed-ID set.
- Define the `completion.max_passes` limit as one counter for each role per
  spec; reset role counters when selecting a new spec. Retries of the same role
  within one spec share that spec's counter.
- Integrity verification remains phase-boundary behavior. Do not promise
  continuous detection of a protected file that is changed and restored within
  one agent invocation.
- Insert a spec ID into the completed set only after implementation review is
  approved and all applicable archival and lifecycle actions succeed. Continue
  to the next spec only at that point.

### Configuration and compatibility

- Do not add a profile field to enable autonomous mode; it is the default
  operation of the CLI.
- Keep the profile schema and `specs.selection` behavior compatible with
  schema version 3. This change does not introduce a new selection policy.
- Update user-facing help, README workflow documentation, examples, and the
  bootstrap skill so none of them instruct users to perform separate planning
  and implementation invocations for the normal workflow.
- Preserve actionable errors and exit codes for all explicit modes and invalid
  option combinations.

## Acceptance criteria

1. Bare `spec-loop` discovers the next eligible spec, creates and independently
   approves a missing plan, implements and completes the spec, then repeats for
   the remaining eligible queue.
2. Bare `spec-loop` with an existing plan skips plan authoring/review and starts
   with implementation using that plan.
3. A bare run stops successfully after the final eligible spec and prints that
   no further specifications are available.
4. With archival disabled, a successful first spec is not selected again during
   the same run; continuation reaches later specs exactly once.
5. `--plan` remains plan-only, and `--review` retains check/review-first
   behavior for the initially selected spec. Neither mode silently enters the
   autonomous lifecycle for that first spec. After the first review is approved,
   `--review --continue` continues with the normal plan-if-needed and
   implementation lifecycle for later specs.
6. `--spec ID` without `--continue` automatically plans only that spec when its
   plan is missing, then implements and completes only that spec. `--spec ID
   --continue` continues according to configured ordering after completion.
7. An initial empty active queue succeeds as a no-op. A later empty queue after
   one or more completions also succeeds. An explicit invalid `--spec ID`
   remains an error.
8. `--dry-run` in autonomous mode invokes no agents or configured commands and
    mutates no files. Its point-in-time queue snapshot includes each current
    spec, plan existence/action, continuation order, and resolved resources. It
    validates every snapshot entry fail-closed and does not reserve the queue.
9. Rediscovery after each completion uses current configured ordering, including
    specs added during the run, while completed IDs are never selected twice in
    that run.
10. Planning failure, blocked output, check/implementation/review failure after
    configured recovery, integrity failure, cancellation, and action failure
    stop continuation without marking the active spec complete.
11. Existing plan files are treated as approved, and only explicit `--plan`
    revises them. `--review` never creates a missing plan.
12. Per-spec integrity, plan read-only protection, run logs, and completion
    actions behave the same as when planning and implementation are invoked
    separately. Role and repair state resets between specs; `max_passes`
    counters are per role per spec.
13. Completed IDs are recorded only after successful completion actions, and
    continuation starts only after that transition. With archival disabled,
    this prevents same-run reselection.
14. Deterministic integration tests use temporary non-Git projects and fake
    backends/processes to cover missing and existing plans, multi-spec
    continuation, explicit mode boundaries, dry-run behavior, and archival
    disabled selection, including dynamically added lower-sorted specs.
15. User-facing CLI help, README workflow diagrams/text, profile examples, and
    the bootstrap skill describe the autonomous default and the separate
    explicit modes accurately.
16. Run `make check` after implementation.

## Non-goals

- Adding an autonomous setting to repository profiles.
- Combining `--plan` and `--review` or weakening their existing exclusivity.
- Creating plans automatically in review-only mode.
- Changing plan approval criteria, implementation readiness schemas, check
  semantics, finding adjudication, archival rules, or lifecycle action
  permissions.
- Automatically creating, modifying, or inventing specifications that are not
  present in the active discovery queue.
- Recovering by discarding user changes, bypassing integrity protection, or
  treating a failed spec as complete.
