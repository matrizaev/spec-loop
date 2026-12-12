# Spec 018: Convergent Plan Review

**Status:** Complete

## Goal

Make the plan author/review/audit loop converge. Approval must come once the real defects are fixed, instead of the loop running indefinitely on findings that keep getting more exotic.

These rules stay unchanged:

- every finding the audit marks supported and required is still fixed;
- every reviewer still starts fresh;
- by default, the plan loop still runs until the plan is approved.

What changes is what counts as a valid finding and how plans are repaired. A fresh reviewer then has a fixed bar it can reach, and `no_issues` becomes reachable once the real defects are gone.

This spec also splits `completion.max_passes` into two settings with the same counting: `plan.max_passes` for the plan roles and `implementation.max_passes` for the implementation roles. Users can cap plan authoring without capping implementation, and the other way round. Both are unlimited by default.

## Motivation

Plan review diverges in a recognizable pattern. The first few rounds find real defects. Later rounds keep producing about the same number of findings, but they move away from the spec. They target hypothetical inputs, runtime internals, and the machinery the plan added to fix earlier findings. The auditor confirms these findings because they reproduce. The author answers them with more machinery, and that machinery becomes the next round's target.

### Large repository

A plan-only run ran 39 author/review/audit rounds over about 12.7 hours without approval.

- **Finding counts:** every round reported 2–6 findings, and the auditor marked 2–5 of them as required. The count did not fall as the plan improved.
- **Repeated rules:** many findings were new instances of the same few cross-cutting rules. For example, one rule ("each write reserves capacity in the buffer it actually appends to, and reservations compose") was reported site by site in about 20 rounds.
- **Detail creep:** late findings moved to test-oracle and fixture-construction detail.

### Small project

A 55-line Python module with a 24-line spec diverged the same way, after the first version of this spec's rule-level and coverage guidance had been applied.

- **Round 1 was real:** missed preconditions in `close_account` and `transfer`, and a missing invariant.
- **Round 3 was not.** Five of its six findings were marked required:
  - an amount object whose `__isub__` mutates itself;
  - copy guards that keep a weak reference to the ledger;
  - `__hash__` failures in the middle of `transfer`;
  - a `str` subclass that makes the `LedgerError` message raise.
- **The reviewer's evidence:** it fetched CPython `dictobject.c` and `setobject.c` and wrote probe classes to prove these.
- **The auditor's reasoning:** it accepted them as supported and required because the probes reproduced them and the spec says "validates all of its inputs".
- **Plan growth:** the plan grew from about 120 to 536 lines.

### Small project, after the convergence controls

The same project was rerun after the input-domain, anchoring, minimal-design, and plan-audit rules below (except the narrow-domain rule) were implemented. It was approved after 3 rounds, 8 agent calls, and about 18 minutes. No finding used crafted protocol overrides or interpreter source.

The domain was still a weak point:

- **A generous domain:** the author declared its input domain as "ordinary hashable keys" and "Python integers with no fixed bound", which is more than the module's only caller or the spec needs.
- **Extreme values inside it:** both required findings depended on extreme values that this domain admitted. One was an integer key of `10**4300`, which makes `str()` of the error raise `ValueError`. The other was a pair of keys nested 1,200 tuples deep, which makes the planned equality check raise `RecursionError`.
- **Audit:** the auditor marked both required because the values were "covered by the plan's dictionary-key domain".
- **Repair by hardening:** the author added handling for these values (fallback error text, a second interpreter version, and pinned conversion limits) rather than narrowing the domain. The plan grew from 124 to 215 lines.

The anchoring bar held, but it trusts whatever domain the author declares. A domain written as broadly as the language allows makes every extreme value an in-domain finding.

### Small project, with the narrow domain

After the narrow-domain rule was implemented, the same project was approved after 1 round, 3 agent calls, and about 3.5 minutes. The author declared string account IDs and ordinary-sized integer amounts, and the plan stayed at 149 lines.

The one finding was valid but was dropped:

- **The finding:** `AGENTS.md` requires the standard library only, pytest, and minimal changes. The plan stated these rules in its opening lines but did not record them in `## Invariants`. The plan author contract requires every such cross-cutting rule there, and the reviewer correctly reported it as missing required content.
- **The audit:** it classified the finding `supported` / `not_required` because "neither [`AGENTS.md`] nor Spec 001 requires those rules to appear under that heading", and the plan already followed them.

The auditor's prompt says required plan content counts, but never says what that content is. The structure rules live only in the author and reviewer prompts, so the auditor read "required" as "required by the spec". On a larger repository, the same reading would drop a genuinely missing invariant or affected-place list.

### Conclusion

Size is an amplifier, not the cause. The causes are in the review contract:

1. The input domain and threat model are undefined, so "all inputs" is read as arbitrary hostile objects.
2. Findings need not be anchored to a spec violation that can happen with in-scope inputs. Reproducibility alone is treated as sufficient.
3. Defects in machinery the plan itself introduced are fixed by adding more machinery instead of simplifying.
4. Repairs fix the cited instance, not the rule. This was the dominant pattern in the large-repository run.
5. Review covers a sample of the plan, so each fresh reviewer finds a different sample.
6. A declared domain is treated as scope even when it is broader than any caller or the spec needs, so extreme values inside it become required findings.
7. The auditor does not know which plan content the plan contract requires, so it can mark a valid missing-content finding not required.

## Implementation status

Everything in this spec except the plan-audit definition of required plan content is already implemented in the working tree:

- rule-level repair;
- required `## Invariants` and `## Slices` sections;
- full-coverage review;
- the auditor naming the general rule;
- the input-domain invariant, minimal design, the finding anchoring bar, and the plan-audit actionability bar;
- the narrow-domain rule;
- the split pass limits.

The "Required content:" rule under "PlanAudit: anchoring bar and simplest correction", and its part of acceptance criterion 3, are new.

## Existing behavior

- **Plan author:**
  - required sections, rule-level repair, and invariant content as implemented by the first version of this spec;
  - nothing says how robust the design must be, or what inputs it serves.
- **Plan review:**
  - checks every acceptance criterion, slice, and invariant, and reports every actionable, evidence-backed gap;
  - nothing bounds the input domain, or excludes findings that only affect plan-added machinery.
- **Finding audit:**
  - `FINDING_AUDIT_CONTRACT` is shared by PlanAudit and ReviewAudit;
  - it rejects "speculative hardening … without demonstrated need";
  - a reproducible probe is treated as demonstrated need, and a supported defect that the spec can be read to cover is marked required.
- **Plan loop:** every supported and required finding is sent to the plan author.
- **`completion.max_passes`:**
  - **Config:** `CompletionConfig { max_passes: usize }` (`src/config/mod.rs`) is read from `[completion]`. The default is `0`, meaning unlimited.
  - **What it counts:** calls per role per spec. `begin_agent_attempt` (`src/workflow/agents.rs`) increments `role_calls[role]` before every agent attempt, including transport retries, validation-correction retries, and blocker-resume re-invocations.
  - **Reset:** `role_calls` is cleared for each spec, in `prepare_selected_spec` and `run_plan_workflow`.
  - **Limit:** when a role's count reaches `max_passes`, it fails with "{role} reached profile completion.max_passes limit (N); changes preserved. Increase completion.max_passes and resume with `{resume}`." The resume command is `--plan --spec ID` for plan roles, `--spec ID` for Implementation, and `--review --spec ID` for review roles.
  - **One number for every role:** all roles share one number, so the plan roles cannot be capped without capping the implementation roles the same way.
  - **Where it appears:** dry run prints "Maximum calls per role: N (0 means unlimited)". The repository profile and three example profiles set `[completion] max_passes = 0`.

## Requirements

### Required plan sections

Every plan written or revised by PlanAuthor contains at least these two level-2 Markdown headings, each spelled exactly as shown, as a line of its own, outside fenced code blocks:

- **`## Invariants`**: the plan's cross-cutting rules, including the input domain (see below).
  - The section is never empty or omitted. The input-domain invariant is always present.
  - If no other rule applies in more than one place, the section says so and gives the reason.
- **`## Slices`**: the ordered implementation slices, each as a level-3 heading (`### `) under it.
  - There is at least one slice. A small or naturally indivisible change uses exactly one.
  - Spec 009's per-slice content guidance and its rules against artificial splitting still apply.

Other sections stay at the author's discretion. The requirement is stated in the PlanAuthor prompt and enforced by PlanReview through ordinary findings. The workflow engine does not parse or validate plan structure.

### PlanAuthor: input domain invariant

`## Invariants` contains an input-domain invariant. It states:

- the inputs, types, value ranges, callers, and trust level the design serves;
- the evidence for that domain: spec text, repository instructions, existing types and signatures, existing callers, and documentation.

Rules for the domain:

- **Grounded in evidence:** the domain is derived from evidence, not chosen for convenience. It must include everything the spec or repository instructions require to be handled.
- **Untrusted input:** it covers untrusted, adversarial, or malformed input only when the spec or repository instructions say so, or existing code exposes the operation to such input.
- **Explicit exclusions:** the invariant states plainly what is out of domain. Examples: crafted objects that override language protocols, monkeypatching, and interpreter or runtime internals.

### PlanAuthor: minimal design

- **Simplest design:** choose the simplest design that satisfies every spec requirement and repository instruction for the declared input domain.
- **No out-of-domain defenses:** do not add defensive machinery for out-of-domain inputs. That includes guards, copies, wrappers, staging layers, and sanitizers.
- **Repair by simplifying first:** when repairing, simplify or remove machinery before adding more. If a finding targets machinery the plan introduced, first check whether a simpler design that meets the spec removes the problem. If it does, adopt it.
- **No growth beyond need:** do not grow the plan beyond what the spec and the required sections need.

### PlanAuthor: fix the rule, not the instance

- **Every finding fixed, everywhere:** every finding in the repair handoff must be fixed. The repair also fixes every other place the same rule is broken, not only the cited location.
- **Procedure:** for each actionable finding, the author:
  - identifies the general rule the finding shows is broken (from the selected spec, the repository instructions, or an existing invariant);
  - searches the plan and the relevant repository sources for every other place that rule applies;
  - fixes every place that does not comply.
- **Record as an invariant:** if the rule applies in more than one place, the author records it as an invariant in `## Invariants`, or updates the existing invariant.
- **Scope:** fixing other violations of the same rule is in scope. This does not permit unrelated changes, speculative hardening, or scope beyond the selected spec.
- **Unsupported findings:** findings the audit marked unsupported or not required must not drive plan changes.

### PlanAuthor: invariant content

Each invariant other than the input domain states:

- the rule;
- the exact read-only search commands or procedure used to list where it applies, with the observed results;
- every place it applies, as a list or table;
- a completeness check that the implementer and reviewers can rerun;
- which slices cover which places.

Slices refer to invariants instead of restating them. Every list of affected places is complete in the plan itself, not deferred to the implementer.

### PlanReview: anchored findings

A finding must show that at least one of the following is true:

1. **Spec violation:** an implementer following the plan would produce behavior that violates a specific requirement of the selected spec, or a specific repository instruction, for inputs within the declared input domain;
2. **Undecided decision:** the plan leaves a consequential decision unmade, so the implementer would have to research or decide something the plan should have settled;
3. **Wrong domain:** the declared input domain itself is wrong. This needs evidence from the spec, repository instructions, existing types, existing callers, or documentation that in-scope inputs fall outside it. Probes with constructed objects do not count as this evidence.
4. **Structural requirement missing:** a required plan section or invariant content is missing.

These are not findings:

- **Out-of-domain behavior:** behavior reachable only with out-of-domain inputs, such as crafted objects that override language protocols, monkeypatching, or interpreter and runtime internals. This applies unless the spec or repository instructions cover such input.
- **Defects in plan-added machinery** that do not lead to one of the four outcomes above;
- **Robustness beyond the spec:** hardening, defensive checks, or diagnostics quality that the spec or repository instructions do not require;
- **Alternative designs** that are no more compliant than the plan's.

Each finding's `requirement` names the spec requirement, repository instruction, or required plan content it is anchored to. Its `evidence` shows the concrete in-domain scenario or the missing decision.

When a finding targets machinery the plan introduced, its `proposed_correction` prefers simplifying or removing that machinery over adding to it, whenever a simpler compliant design exists.

The reviewer returns `no_issues` when no anchored findings remain, even if further hardening is conceivable.

### PlanReview: full coverage and every violation of a rule

- **Fresh context:** each reviewer starts with a fresh context and gets no earlier findings.
- **Full coverage:** the reviewer checks every acceptance criterion, every slice, and every invariant. It does not stop after a few deep investigations.
- **Missing sections:** a missing `## Invariants`, `## Slices`, `### ` slice, or input-domain invariant is a finding.
- **Missing cross-cutting rule:** so is a cross-cutting rule missing from `## Invariants`, or a "no cross-cutting rules" statement that evidence contradicts.
- **Every location of a broken rule:** when a rule is broken in one place, the reviewer checks every other place the rule applies. It reports all violating locations of that rule in one finding, with evidence for each.
- **Invariant lists:** the reviewer checks each invariant's list of affected places with its recorded search procedure. A missing place is a finding against the invariant.
- **Every anchored gap:** the reviewer reports every anchored gap it finds, not a sample.
- **Unchanged rules:** report only actionable, evidence-backed gaps; do not invent findings; return `no_issues` when there are none.

### PlanAudit: anchoring bar and simplest correction

These rules apply to PlanAudit only. ReviewAudit keeps the current shared contract unchanged.

- **Classification stays factual:** `classification` still reports whether the stated facts hold.
- **When a finding is required:** `actionability` is `required` only when the finding meets the anchoring bar above. A reproducible probe establishes facts. It does not establish that the scenario is in scope.
- **Required content:** the auditor is told what required plan content is, because the plan contract defines it, not the selected spec. It is:
  - the `## Invariants` and `## Slices` sections, with at least one `### ` slice;
  - the input-domain invariant;
  - every cross-cutting rule from the spec or repository instructions that applies in more than one place, recorded in `## Invariants`;
  - for each other invariant: the rule, the search procedure and results, the complete list of places, the completeness check, and the slice mapping.

  A supported finding that such content is missing is `required`. That holds even when the plan already follows the rule elsewhere, and even though the spec does not mention the plan's headings.
- **Out of scope but true:** a finding that is factually true but out of domain, about plan-added machinery without an anchored violation, or about robustness beyond the spec, is classified `supported` / `not_required`.
- **Simplest correction:** for a required finding against plan-introduced machinery, the rationale states whether a simpler compliant design removes the defect. If one does, the rationale states that simplification as the smallest adequate fix.
- **Name the rule:** for each required finding, the rationale states the general rule the finding is an instance of, when it applies beyond the cited location.
- **Scope of the audit:** the auditor still audits only the supplied findings. It must not add, remove, or rewrite findings.

### Narrow input domain

A value is **caller-backed** when an existing caller produces it, or when the selected spec or the repository instructions require it to be handled. A value is **extreme** when it is far beyond ordinary use or near an interpreter or runtime limit, for example a huge integer, a deeply nested structure, or a value that triggers a conversion, recursion, or size limit.

- **PlanAuthor, narrow domain:** the input-domain invariant is as narrow as the evidence allows. It describes the values that existing callers and the spec produce or require, not every value the language or an untyped signature accepts.
- **PlanAuthor, extreme values excluded:** the invariant excludes extreme values unless they are caller-backed, and lists that exclusion with the other explicit exclusions.
- **PlanAuthor, narrow instead of harden:** when a finding shows that planned behavior fails only for values that the domain admits but that are not caller-backed, the author narrows the domain and records the reason, instead of adding handling for those values.
- **PlanReview:** a finding that depends on extreme values that are not caller-backed is not a finding, even when the declared domain's wording admits them. It joins the excluded kinds under "PlanReview: anchored findings".
- **PlanAudit:** the plan's own description of its domain is not enough to make a finding required. A finding that depends on extreme values is `required` only when those values are caller-backed. Otherwise it is classified `supported` / `not_required`.
- **Domain evidence unchanged:** "wrong domain" findings (kind 3 above) still need evidence from the spec, repository instructions, existing types, existing callers, or documentation. A domain that is narrower than the language allows is not by itself wrong.

### Separate pass limits for plan and implementation roles

- **Same behavior, two numbers:** how `max_passes` counts, resets, stops, and reports is unchanged. Only the single number is replaced by two:
  - **`plan.max_passes`:** in the existing `[plan]` table. It applies to PlanAuthor, PlanReview, PlanAudit, and PlanClarification.
  - **`implementation.max_passes`:** in a new `[implementation]` table. It applies to Implementation, Review, ReviewAudit, and ReviewClarification.
- **Defaults:** both are optional non-negative integers, default `0`, which means unlimited.
- **Which limit applies:** the limit is chosen by role, not by command-line mode. A plan authored during an autonomous or `--spec` run uses `plan.max_passes`. Implementation and review in any mode use `implementation.max_passes`.
- **Counting unchanged:** each role still has its own counter, incremented before every agent attempt (including transport retries, validation-correction retries, and blocker-resume re-invocations), and cleared for each spec.
- **Stop behavior unchanged:** the error and the resume commands stay as they are. The error names the field that applies, for example "PlanReview reached profile plan.max_passes limit (3); changes preserved. Increase plan.max_passes and resume with `--plan --spec ID`."
- **Strict validation:** both tables reject unknown fields. Invalid values fail profile validation with the field path.
- **`[completion]` removed:** `completion.max_passes` and the `[completion]` table are removed. A profile containing `[completion]` fails validation before any agent or command runs. The error names the profile path and says that `completion.max_passes` was replaced by `plan.max_passes` and `implementation.max_passes`. `schema_version` stays `3`.
- **Dry run:** "Maximum calls per role" is replaced by two lines: `Maximum calls per plan role: N (0 means unlimited)` and `Maximum calls per implementation role: N (0 means unlimited)`.
- **Profiles and README:**
  - replace `[completion] max_passes` in `.spec-loop.toml` and the example profiles with the two new fields;
  - document both fields, which roles each covers, and the removal of `completion.max_passes` in the README.

### Unchanged behavior

- **Repair routing:** every finding marked supported and required is still sent for repair. There is no severity filter. The anchoring bar defines what a valid finding is; it does not rank valid findings.
- **Plan loop:** unchanged. No new stage or check, no stall detector, and no early stop. The pass limit works as `max_passes` does today, with its own number.
- **Protocol:** response schemas, the repair-handoff JSON shape, review/audit/repair transitions, and blocker adjudication are unchanged.
- **Other roles:** implementation-phase roles, and ReviewAudit's contract, are unchanged.

## Acceptance criteria

1. **PlanAuthor prompt.** The generated PlanAuthor prompt:
   - requires the `## Invariants` and `## Slices` sections as specified, including the input-domain invariant and at least one `### ` slice;
   - requires the input-domain invariant's content: domain, evidence, explicit exclusions, and untrusted input only when the spec, instructions, or existing exposure require it;
   - requires the domain to be as narrow as the evidence allows, to exclude extreme values that are not caller-backed, and to be narrowed, with the reason recorded, instead of hardened when a finding depends only on values that are not caller-backed;
   - requires minimal design for the declared domain, no out-of-domain defensive machinery, and repair by simplifying or removing plan-introduced machinery before adding more;
   - keeps rule-level repair, the invariant content list, and the rule that unsupported or not-required findings must not drive changes.
2. **PlanReview prompt.** The generated PlanReview prompt:
   - states the anchoring bar (the four valid kinds of finding) and the excluded kinds, including findings that depend on extreme values that are not caller-backed, even when the declared domain admits them;
   - requires `requirement` and `evidence` to show the anchor;
   - prefers simplification in `proposed_correction` for plan-introduced machinery;
   - requires `no_issues` when no anchored findings remain, even if further hardening is conceivable;
   - keeps full coverage, every violation of a rule in one finding, invariant-list checks, missing-section findings, fresh context, and the existing review outcome contract.
3. **PlanAudit prompt.** The generated PlanAudit prompt:
   - states that reproducibility establishes facts, not scope;
   - limits `required` to anchored findings;
   - lists the required plan content, and marks a supported missing-content finding `required` even when the plan follows the rule elsewhere or the spec does not mention plan headings;
   - classifies factually true out-of-domain, machinery-only, or beyond-spec findings as `supported` / `not_required`;
   - states that the plan's own description of its domain does not make a finding required, and marks a finding that depends on extreme values `required` only when those values are caller-backed;
   - asks for the simplification check on plan-introduced machinery, and for the general rule;
   - still forbids adding, removing, or rewriting findings.
4. **ReviewAudit unchanged.** The generated ReviewAudit prompt does not contain the plan-audit anchoring, domain, required-content, or simplification additions. Its finding-audit contract text is unchanged.
5. **Other roles unchanged.** Implementation, Review, PlanClarification, and ReviewClarification prompts do not receive the plan-structure, input-domain, anchoring, minimal-design, plan-repair, or full-coverage guidance.
6. **Workflow and schemas unchanged.** Apart from the split pass limits, the plan and implementation loops' stages, checks, and transitions are unchanged, and the engine does not read plan structure. Generated JSON schemas, the frozen role-schema baseline, typed response contracts, and audit-to-repair routing are unchanged.
7. **Limit config.**
   - Profiles with `plan.max_passes` and `implementation.max_passes` parse.
   - An omitted field defaults to `0`.
   - Invalid values fail with the field path.
   - A profile containing `[completion]` fails with the replacement message and the profile path, before any agent invocation.
8. **Plan limit.** Existing tests that exercise the `max_passes` limit on plan roles pass with `plan.max_passes` and report it in the error. A test shows that `plan.max_passes = 1` stops a plan role at its second call, while implementation roles under `implementation.max_passes = 0` are not limited.
9. **Implementation limit.** Existing tests that exercise the `max_passes` limit on implementation and review roles pass with `implementation.max_passes` and report it in the error. A test shows that `implementation.max_passes = 1` stops an implementation-phase role at its second call, while plan roles under `plan.max_passes = 0` are not limited.
10. **Counting unchanged.** Existing tests for retry exhaustion, blocker-cycle exhaustion, and per-spec reset keep passing, with only the profile field and error-text changes.
11. **Reporting and cleanup.**
    - Dry-run output shows both limit lines.
    - No `completion.max_passes` reference remains in `src/`, `tests/`, `examples/`, `.spec-loop.toml`, or `README.md`, except the rejection message, its tests, and README migration text.
    - All example profiles validate.
12. **Test hygiene.**
    - Prompt tests assert criteria 1–5.
    - Workflow tests use fake processes and temporary non-Git projects.
    - Tests need no network, live model, credentials, Git, or developer worktree state.
    - `make check` passes.

## Non-goals

- Engine-side parsing or validation of plan structure, or any new stage, check, or transition in the plan loop.
- Severity levels, ranking valid findings, or approving a plan with unresolved required findings.
- Giving reviewers earlier findings, or any other cross-round reviewer memory.
- Stall detection, or stopping or alerting the user before a plan is approved other than through the opt-in `plan.max_passes`.
- Any change to how passes are counted, reset, or reported, other than splitting the number in two; a whole-run or cross-spec budget; or wall-clock, token, or cost limits.
- Automatic migration of `completion.max_passes`, or a schema version bump.
- Changes to implementation-phase prompts, ReviewAudit, or the implementation review loop other than its own pass-limit setting.
- Schema-enforced coverage ledgers, parallel or partitioned reviewers, per-slice planning, or other protocol changes.
- Splitting or rewriting user specifications.
- Fixture projects or live-model evaluations in the test suite. Model behavior is not deterministic and needs a backend subscription. A manual run on a throwaway project remains a useful check, but it is not a gate.
