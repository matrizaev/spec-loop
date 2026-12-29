# Spec Loop

Spec Loop is a Rust CLI for specification lifecycle automation. This guide covers installation, configuration, backends, and security.

## Install and build

```sh
cargo install --path /path/to/spec-loop
spec-loop --help
make check
```

Run Spec Loop from a directory containing `.spec-loop.toml`. Start with [starter profile](examples/profiles/starter.toml). Profiles use strict TOML schema version 3; version 1 and 2 profiles require manual migration. Unknown fields and invalid values fail validation.

## Workflow

A bare `spec-loop` invocation is autonomous. It discovers eligible specs, uses each existing plan as the approved implementation input, and authors plus independently reviews only missing plans before implementing, checking, reviewing, and completing each spec. After each successful completion it rediscovers the queue using the configured order; IDs completed in this run are not selected again, even when archival is disabled. An empty initial or subsequent queue is a successful no-op.

```mermaid
flowchart TD
    start([Start]) --> preflight[Load profile; validate options and resources]
    preflight --> mode{Explicit --plan, --review, or --spec?}

    mode -->|No: autonomous default| dry{--dry-run?}
    dry -->|Yes| snapshot[Discover one point-in-time queue snapshot; validate every entry]
    snapshot --> report[Report each spec, plan, archive, checks, actions, and position]
    report --> done([Exit without agents, commands, or mutation])
    dry -->|No| select[Select next eligible spec]
    select --> found{Spec found?}
    found -->|No| empty[Report no eligible specs; succeed]
    empty --> done
    found -->|Yes| hasPlan{Existing plan?}
    hasPlan -->|Yes| implement[Implement current slice]
    hasPlan -->|No| author[Author and independently review missing plan]
    author --> planReady{Plan approved and on disk?}
    planReady -->|No| author
    planReady -->|Yes| implement
    implement --> checks[Run configured checks]
    checks -->|Failed| implement
    checks -->|Passed| review[Review slice and earlier behavior. Include full spec on last slice]
    review -->|Repair| implement
    review -->|Approved| more{Another slice?}
    more -->|Yes| replan[Replan next slice using actual changes]
    replan --> planReview[Independently review next slice plan]
    planReview -->|Repair| replan
    planReview -->|Approved| implement
    more -->|No| complete[Archive and run configured completion actions]
    complete --> rediscover[Record completed ID and rediscover live queue]
    rediscover --> select

    mode -->|--plan --spec ID| planOnly[Author/review plan only; never implement]
    planOnly --> done
    mode -->|--review --spec ID| reviewFirst[Require existing plan; run checks and review first]
    reviewFirst --> reviewApproved{Review result?}
    reviewApproved -->|Findings need repair| repair[Repair using existing implementation workflow]
    repair --> reviewFirst
    reviewApproved -->|Approved, no --continue| done
    reviewApproved -->|Approved, with --continue| later[Continue with normal lifecycle for later specs]
    later --> select
    mode -->|--spec ID| oneSpec[Use normal plan-if-missing implementation lifecycle]
    oneSpec --> oneComplete{--continue?}
    oneComplete -->|No| done
    oneComplete -->|Yes| select
```

Use `--spec ID` to start the normal implementation lifecycle at one eligible spec. It uses an existing plan or creates and independently approves a missing plan. Without `--continue`, only that spec is processed; with `--continue`, successful completion continues through later eligible specs. `--continue` is redundant for the bare autonomous default. An existing plan is treated as approved on entry, even if planning was interrupted. Use `--plan --spec ID` to review or fix it before implementation.

Plans should extend the project's existing behavior with the smallest complete change. Reviewers report unjustified scope expansion for audit and repair. Each `###` heading under `## Slices` identifies one slice in order. If the plan lacks usable slices, revise it with `--plan --spec ID`.

The first implementer inspects the workspace and reports how many consecutive slices are already complete in the required `completed_slices` response field. Subsequent implementation calls and blocked responses use zero. With no completed work it implements the first slice. Otherwise Spec Loop replans the first incomplete slice, or runs checks and full review if all are complete. Each invocation starts from the current files.

Checks and review cover one slice at a time, including regressions in earlier work. Once a slice passes, PlanAuthor can revise only the next slice’s body in place. Independent plan review and any repairs finish before implementation continues. The last review covers the entire spec before completion.

`--plan --spec ID` is the explicit plan-only/revision operation; it does not start implementation. `--review --spec ID` requires an existing plan and starts with checks and review rather than implementation; if findings need repair, the existing repair workflow may invoke implementation. With `--review --spec ID --continue`, only the initial entry is review-first; later specs use the normal existing-plan-or-create-missing-plan implementation lifecycle.

Bare `--dry-run` validates and reports the currently eligible queue as a point-in-time snapshot, including each plan action/path, archive state, checks/actions, and continuation position. It does not invoke agents or configured commands, mutate files, or reserve specs. `--spec ID --dry-run` is scoped to the selected spec.

## Configuration

The default backend is built-in OpenAI. Set non-empty `agent.model` and configure ChatGPT authorization before use. Select `agent.backend = "pi"`, `"claude"`, or `"codex"` to run Pi, Claude Code, or OpenAI Codex CLI. Their executable defaults are `pi`, `claude`, and `codex`; their model is optional and defaults to the harness's configured model.

Subprocess backends accept `agent.extra_args`, an ordered array of additional CLI arguments. Each item is passed as one argv value without shell interpretation, after Spec Loop's model and thinking arguments. For Codex, extra arguments precede the final `-` stdin marker. For example, Codex approval configuration can be passed with `extra_args = ["--config", 'approval_policy="never"']`. This field is invalid for the built-in backend.

Optional per-stage model and thinking settings override global values. Thinking levels are `off`, `minimal`, `low`, `medium`, `high`, `xhigh`, and `max`. Built-in maps `off` to `none` and other values directly to reasoning effort. Pi passes all levels through as `--thinking`; Claude Code's `--effort` accepts `low`, `medium`, `high`, `xhigh`, and `max`; Codex maps `off` to `none` and passes `minimal`, `low`, `medium`, `high`, `xhigh`, and `max` as `model_reasoning_effort`. A level unsupported by the selected backend is rejected during profile validation.

Built-in-only options:

- `agent.context_window_tokens` and per-stage limits are positive user-provided values, not model facts. A stage limit overrides the global limit. A stage model override without its own limit has unknown context capacity. No limit is inferred from model names or fetched from a catalog. Every subprocess backend (Pi, Claude Code, and Codex CLI) rejects these fields.
- `agent.context_compaction` defaults to `false` and opts the built-in backend into the native Responses API compaction operation; subprocess backends cannot enable it. With an applicable user-supplied context limit and trustworthy usage from the latest completed generation, compaction runs before the next generation request when input plus output usage is at least 80% of that limit. It does not estimate missing usage or infer a limit. Unsupported or failed compaction stops the role without retrying generation, changing auth/model, or replaying shell calls. See the [official compaction guide](https://developers.openai.com/api/docs/guides/compaction) and [compact API reference](https://developers.openai.com/api/reference/resources/responses/methods/compact). These API documents do not establish ChatGPT OAuth entitlement or selected-model compatibility.
- If `agent.max_tool_calls` is omitted, there is no Spec Loop shell-call count ceiling. A positive value caps calls per role; zero is invalid. This does not imply unlimited provider access, runtime, output, or external resources. Subprocess backends reject the field.
- `agent.max_tool_output_bytes` defaults to a combined stdout/stderr cap of 1,048,576 bytes per shell call; neither stream has a reserved share. Capture consumes the shared budget as pipes are read, without stable stream priority. If lossy UTF-8 decoding expands captured bytes, rendering keeps stdout first, then stderr within the remaining budget, without splitting characters. Overrides must be positive. Subprocess backends reject the field.

### Pass limits

`plan.max_passes` in `[plan]` limits PlanAuthor, PlanReview, PlanAudit, and PlanClarification. `implementation.max_passes` in `[implementation]` limits Implementation, Review, ReviewAudit, and ReviewClarification. Both fields are optional non-negative integers; an omitted value or `0` means unlimited.

Each role has its own call count per spec, shared across all slices and their repairs. Every agent attempt counts, including transport retries, validation-correction retries, and blocker-resume re-invocations. When a role reaches its limit, the workflow stops before another call and preserves changes. Use `--plan --spec ID` for plan roles. Use `--spec ID` for implementation or an intermediate slice review so the remaining slices stay in order. Use `--review --spec ID` for final or standalone whole-spec review.

`completion.max_passes` and the `[completion]` table have been removed. Profiles containing `[completion]` are rejected before any agent or configured command runs; remove that table and set `plan.max_passes` and `implementation.max_passes` instead.

## Backends and security

### Pi

Pi uses the user's configuration, tools, extensions, MCP servers, skills, project trust, context files, and inherited environment. Spec Loop adds no Pi resource overrides and cannot sandbox Pi resources or external effects.

### Claude Code

Claude Code uses the user's configuration, tools, resources, and inherited environment. Spec Loop adds no Claude Code resource overrides and cannot sandbox Claude Code resources or external effects.

### OpenAI Codex CLI

Codex CLI uses the user's configuration, tools, resources, and inherited environment. Spec Loop adds no Codex resource overrides and cannot sandbox Codex resources or external effects.

All subprocess backends receive role prompts on stdin. A reported Claude or Codex permission denial fails that role without retry. Authentication commands remain built-in-only.

### Built-in OpenAI

Built-in roles use OpenAI ChatGPT OAuth, the Responses API, and the built-in shell tool only. They do not use API keys, `OPENAI_API_KEY`, or authentication/provider fallbacks. Commands run automatically without per-command approval using `/bin/sh -c`, inherited environment, and same-user permissions. They may access or transmit credentials and affect files or systems outside the worktree. This is not a sandbox; Spec Loop cannot guarantee isolation or reversibility. Pi extensions, MCP, skills, trust, and context integration are not available. Unsupported platforms fail rather than changing shell semantics.

The provider is asked for strict Structured Outputs from shared role schemas; Spec Loop validates response shape and semantics locally. Compatibility of this OAuth path, account entitlement, selected model, and Structured Outputs combination is not established. Provider rejection fails without weaker-format or authentication fallback.

Built-in generation prefers Responses WebSocket mode and always sets `store=false`; it uses the implicit default lane and does not send `stream_id`. On a live connection, continuation can send `previous_response_id` with only newly added shell results. Socket state and response IDs are invocation-local, are never persisted, and do not cross into a later correction invocation. After a disconnect or missing response cache, Spec Loop opens a new connection and resends full local history. If WebSocket setup is unavailable or the provider rejects continuation, it switches to HTTP SSE for the rest of that invocation and sends full history on each request. Native compaction remains an HTTP operation; validated compacted state starts a fresh WebSocket chain. Incremental transport reduces repeated serialized request payload bytes, but prior context remains model input and this does not establish lower input-token billing.

A controlled direct-use probe completed two chained `store=false` WebSocket responses on one connection; `stream_id` was rejected, so the route uses the default lane. A synthetic HTTP request on that OAuth route succeeded with `store=false` and returned HTTP 400 with `{"detail":"Store must be set to false"}` for `store=true`. Public Responses API documentation supports `store=true` generally, but this OAuth route rejects it. These observations do not establish general OAuth entitlement or selected-model compatibility. See [Responses API creation](https://developers.openai.com/api/reference/resources/responses/methods/create) and [WebSocket mode](https://developers.openai.com/api/docs/guides/websocket-mode).

### ChatGPT authentication

Run `spec-loop auth login`. Login uses the official ChatGPT sign-in flow for eligible plans and requires `chatgpt.tokens.use.direct`. API keys and device-code login are unsupported. Login prints the authorization URL and needs a reachable localhost callback; remote users must provide loopback reachability. Use `auth login --account ID` to reauthorize a registration or `--new-account` to create one. `auth status` does not show tokens. `auth logout [--account ID]` removes local credentials but does not revoke the upstream grant. Auth commands do not load repository profiles.

Credentials use an OS credential store where available, otherwise an owner-restricted file. They stay outside the active project and run logs. Set `SPEC_LOOP_AUTH_DIR` to a non-empty absolute directory outside the project; it directly contains `auth.json`, overrides platform defaults and `XDG_CONFIG_HOME`, and does not migrate existing data or fall back if the path fails. If unset:

- Linux and other non-macOS/non-Windows systems: `$XDG_CONFIG_HOME/spec-loop/auth.json`, or `$HOME/.config/spec-loop/auth.json`.
- macOS: `~/Library/Application Support/Spec Loop/auth.json`.
- Windows: `%APPDATA%\Spec Loop\auth.json`.

Permissions are owner-restricted where supported. If the OS credential store is unavailable, `auth.json` may contain plaintext. A custom path does not encrypt credentials or isolate them from same-user processes. Access tokens expiring within five minutes are refreshed before a new Responses request. Rejected or revoked refresh tokens or lost permission require login. A 401/403 stops without replay.

## Logs and usage

Run logs are stored outside the project with restrictive permissions where supported. They may contain workspace data, credentials, or inherited secrets; secret removal is not guaranteed. Terminal output strips control sequences from displayed agent text, but retained logs and provider transcripts are unchanged.

Built-in usage reports observed completed-response token counts, not billing, quota, remaining access, or failed-request usage. Missing or invalid counts display as `unknown`, not zero. Context percentages compare the last response's input-plus-output tokens with a user-provided limit; they do not predict next-request capacity. Native compact requests count toward provider request attempts, but not completed agent responses or shell calls; valid documented compaction usage is reported separately from generation usage. Pi runs do not show built-in telemetry.

## Development and releases

`make check` runs the local quality gate. Release builds and smoke tests are CI gates. The release workflow builds Linux x86_64 musl binaries.
