# Spec 019: Claude Code and Codex Backends

**Status:** Complete

## Goal

Route agent roles to Claude Code or OpenAI Codex CLI in addition to Pi. Both
new backends behave exactly like Pi: non-interactive subprocesses that reuse
the user's effective harness configuration (authentication, settings,
permission/approval and sandbox policy, tools, MCP servers, skills, plugins,
hooks, instruction files, project trust, and inherited environment). Spec Loop
supplies only the role prompt, an optional model and thinking selection,
machine-readable output, and no-persistence session behavior, then parses the
final assistant response into the existing typed role handoff.

## Scope

This change adds routing, not functionality. Exactly three behavior changes
are in scope:

1. `agent.backend` can select `"claude"` or `"codex"`, which follow the Pi
   subprocess contract.
2. Every subprocess backend, including Pi, receives the role prompt on stdin
   instead of in argv.
3. A Claude or Codex invocation whose machine-readable output reports a
   permission denial fails without retry.

Everything else stays as it is today: workflow, retry policy (except item 3),
prompts, response schemas, run logs, terminal output, telemetry, CLI help,
validation of existing fields, and built-in and Pi semantics. Where this spec
does not say otherwise, a new backend does what Pi does. Do not add log
files, diagnostics, guidance messages, prompt text, configuration fields, or
error-message matching beyond what these three changes require.

## Existing behavior

- `agent.backend` accepts `"builtin"` (default) and `"pi"`.
- The Pi backend runs `pi --no-session --mode json [--model M] [--thinking T]
  -p PROMPT` with argv-safe process APIs, null stdin, inherited environment,
  optional `agent.timeout_seconds`, and cancellation. It parses Pi JSONL,
  requires one settled, non-aborted run with a final assistant message whose
  stop reason is `stop`, and returns non-empty final text.
- Pi failures are retryable through the existing role retry policy. Pi cannot
  resume a typed-response correction continuation.
- `agent.executable` defaults to `pi`. Built-in-only fields
  (`context_window_tokens`, `context_compaction`, `max_tool_calls`,
  `max_tool_output_bytes`) are rejected for Pi.
- Pi uses the canonical role response schema and a one-sentence backend tool
  policy in the role prompt.
- Pi runs report no built-in usage telemetry.

## Requirements

### Configuration

- Add `agent.backend = "claude"` and `agent.backend = "codex"`. Keep
  `"builtin"` as the default and keep profile schema version 3.
- When `agent.executable` is omitted, use the selected backend's executable
  name: `pi`, `claude`, or `codex`. An explicit `executable` keeps its current
  resolution and validation rules. Model this mapping on the typed backend
  kind, not with string comparisons in backend code.
- Reject built-in-only fields for Claude and Codex exactly as for Pi, with the
  same messages, by applying the existing Pi checks to every non-built-in
  backend.
- `agent.model`, per-stage `model`, and `agent.timeout_seconds` behave as for
  Pi. `agent.model` stays optional; when omitted, the harness uses its own
  configured default.
- Map `thinking` per backend with an explicit, exhaustive mapping validated at
  profile load. Reject a level the selected backend does not support, naming
  the field, level, and backend; never substitute a nearby level. Starting
  mapping:
  - Claude `--effort`: `low`, `medium`, `high`, `xhigh`, `max` pass through;
    `off` and `minimal` are rejected.
  - Codex `model_reasoning_effort`: `off` maps to `none`; `minimal`, `low`,
    `medium`, `high`, `xhigh`, `max` pass through.
  The installed harness's help, documentation, or matching source wins over
  this list. When they differ, implement the verified mapping and record the
  evidence in the plan. Do not add profile values the existing
  `ThinkingLevel` enum lacks.
- Do not add backend-specific profile tables, permission or sandbox settings,
  tool allow-lists, environment overrides, or extra-argument pass-through.

### Harness configuration reuse

- Do not pass flags or environment variables that replace, ignore, or narrow
  the user's harness configuration. Specifically, do not pass Claude
  `--bare`, `--settings`, `--setting-sources`, `--mcp-config`,
  `--strict-mcp-config`, `--allowedTools`, `--disallowedTools`,
  `--permission-mode`, `--dangerously-skip-permissions`, or
  `--append-system-prompt`; and do not pass Codex `--ignore-user-config`,
  `--ignore-rules`, `--profile`, `--sandbox`, `--ask-for-approval`,
  `--full-auto`, `--dangerously-bypass-approvals-and-sandbox`, `--trust`,
  `--skip-git-repo-check`, or config overrides other than reasoning effort.
- Inherit the environment unchanged, as for Pi. Do not set
  `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, API-key variables, or provider
  variables. Spec Loop's `auth` commands remain built-in-only.
- The user's permission, approval, sandbox, and trust policy decides what the
  agent may do. Spec Loop does not escalate permissions. A harness refusal,
  such as Codex refusing an untrusted or non-Git directory, is an ordinary
  non-zero exit handled as for Pi; do not match on its text or add guidance.

### Prompt delivery on stdin

- Deliver the prompt on stdin for every subprocess backend (Pi, Claude,
  Codex); no backend passes the prompt in argv.
- Extend `run_process` with an optional stdin payload expressed as a typed
  choice (null stdin or borrowed prompt bytes), not a boolean. Write the
  borrowed bytes without copying the prompt. Checks, lifecycle actions, and
  the built-in shell keep null stdin unchanged.
- Write the payload on its own thread concurrently with stdout and stderr
  capture so neither side can deadlock on a full pipe, then close the pipe so
  the child sees end-of-file. No further input is ever available, so a
  harness that attempts an interactive prompt reads end-of-file instead of
  blocking.
- A child that exits or closes stdin before reading the whole prompt is not a
  write failure in itself: its own exit status and output decide the outcome.
  If the process otherwise succeeds but did not accept the whole prompt, fail
  the invocation as retryable, because the harness did not receive the full
  prompt. Timeout and cancellation stop the writer as well as the child.
- Print the resolved argv and working directory as Pi does today, without the
  prompt. Remove Pi's argv prompt redaction, which becomes dead code.

### Invocation

- Build argv directly, never through a shell, and use the existing
  `run_process` path for timeout, cancellation, concurrent capture, and
  exit-status preservation. Run in the project root.
- Pi argv: `pi --no-session --mode json [--model M] [--thinking T]`, with no
  `-p` and no prompt argument. Confirm with the installed Pi that a stdin-only
  prompt in JSON mode is the complete prompt and that the JSONL contract is
  unchanged; if not, stop and report the evidence instead of keeping argv
  delivery or inventing a workaround.
- Claude argv: `claude -p --output-format stream-json --verbose
  --no-session-persistence [--model M] [--effort E]`, with no prompt argument.
- Codex argv: `codex exec --json --ephemeral [--model M]
  [-c model_reasoning_effort="E"] -`, where `-` reads the prompt from stdin.
  The `-c` value is one argv item.
- Confirm each flag against the installed harness's `--help` and current
  documentation. If a flag has been renamed, removed, or deprecated with a
  documented replacement of the same semantics, use the replacement and
  record the evidence in the plan. Do not add a flag that conflicts with the
  configuration reuse rules.
- Do not request provider-side structured output (`--json-schema`,
  `--output-schema`). Claude and Codex use the canonical role response schema
  in the prompt and the same local parsing and validation as Pi.
- Give Claude and Codex a backend tool-policy sentence equivalent to Pi's,
  naming the harness and stating that it uses the user's effective
  configuration and inherited environment with no Spec Loop overrides. Add
  no other prompt text.
- Correction continuations are unsupported, as for Pi: an invocation that
  receives one fails before spawning, with a backend-named workflow error.

### Output parsing

Parse raw stdout at the backend boundary into `AgentResponse`. Keep raw stdout
and stderr in `AgentRun` and the existing run logs unchanged, regardless of
outcome. Every violation below is a retryable `Agent` error, as for Pi, with
backend name and line number where applicable. Interruption, timeout, and
non-zero exit are handled as for Pi, including a non-zero exit whose stdout
looks successful.

- Claude stream-json:
  - stdout is UTF-8 JSONL; every non-blank line is a JSON object with a string
    `type`.
  - Exactly one `result` event occurs and is the last event.
  - Success requires `subtype = "success"`, `is_error = false`, and a
    non-empty string `result`. Other subtypes, `is_error = true`, a missing
    result, or events after `result` fail with `subtype`, `stop_reason`,
    `terminal_reason`, and `api_error_status` included when present.
  - Fill the existing selected and response model fields as Pi does: the
    `system`/`init` model as selected, a differing assistant-message model as
    response model.
- Codex JSONL:
  - stdout is UTF-8 JSONL; every non-blank line is a JSON object with a string
    `type`.
  - Success requires a final `turn.completed` with no later events, no
    `turn.failed`, and no top-level `error` event. Failures include the
    reported error message.
  - The response is the text of the last completed `agent_message` item of
    the final completed turn and must be non-empty. Do not take text from an
    earlier turn.
  - Leave model fields absent unless the stream supplies them.
- Unknown event types and fields are ignored; missing or ill-typed required
  fields fail.

### Permission denials

- Claude reports permission denials in `system` permission-denied events and
  in the final result's `permission_denials` array, which is authoritative
  when present. Codex reports a declined action as a completed
  `command_execution` item with `status = "declined"`; a generic `failed`
  item is not a denial. Confirm these markers against the installed versions
  and record the evidence in the plan.
- If any denial is reported, the invocation fails with a fatal
  `BackendFailure` and is not retried, even if the run otherwise succeeded.
  The error states the denial count, the reported tool names (Codex:
  `command_execution`), and that permissions are controlled by the user's
  Claude or Codex configuration. It reaches the user through the existing
  failure output; do not add a log file or other output channel.
- Collect denials from valid events on each line before any malformed line,
  and use the final `permission_denials` array when it is well-typed. Do not
  add further recovery rules for malformed denial records.
- The denial rule applies only to a child that exited on its own. It takes
  precedence over a non-zero exit and over a later malformed line. Timeout
  and interruption keep their existing Pi classification even when denial
  markers were captured.
- Pi has no machine-readable denial marker; its behavior is unchanged.

### Architecture

- Implement each harness as its own module under `src/backend/`, alongside
  `pi`. Share only demonstrated common subprocess plumbing (executable
  resolution, argv display, process outcome classification) with Pi; do not
  introduce a generic harness trait or plugin abstraction.
- Extend `backend::create`, `backend::validate_prerequisites`, response-schema
  selection, and tool-policy selection exhaustively.
- Set `AgentRun.usage` to `None` for Claude and Codex, as for Pi.

### Documentation

- Spec Loop is a proxy for the user's intent: running a subprocess backend
  is equivalent to the user running that harness in the same folder with the
  same prompt. Documentation states facts about Spec Loop's own behavior and
  does not add harness-specific security advice, warnings, or caveats about
  the harness's native behavior.
- README: list the new backends and their thinking mappings under
  Configuration, and add Claude Code and Codex subsections to Backends and
  security in the same form and length as the Pi subsection (the harness
  uses the user's own configuration and environment; Spec Loop adds no
  overrides). State that all subprocess backends receive the prompt on stdin
  and that a reported Claude or Codex permission denial fails the role
  without retry.
- Add one example profile per new backend under `examples/profiles/`, shaped
  like the existing Pi examples, and include them in the documented-profile
  validation test.
- Update the bootstrap skill's backend list and field descriptions.

## Acceptance criteria

1. `agent.backend = "claude"` and `"codex"` parse in schema version 3; omitted
   `executable` resolves to `claude` and `codex`; Pi and built-in defaults are
   unchanged.
2. Built-in-only fields are rejected for Claude and Codex with the existing
   Pi messages.
3. Thinking levels follow the verified mapping; unsupported levels fail
   profile validation before any agent or configured command runs.
4. Tests assert exact argv for each subprocess backend with and without
   model/effort. Argv never contains the prompt, any forbidden
   configuration-overriding flag, or a provider structured-output flag.
5. A fake harness receives the exact prompt bytes on stdin followed by
   end-of-file, including prompts beginning with `-` and prompts larger than
   the pipe buffer and 128 KiB, without deadlock while it writes large stdout
   and stderr concurrently. A child that exits without reading stdin is
   classified by its own status; a successful child that did not accept the
   whole prompt fails retryably. Displayed output never contains the prompt.
6. Child environments are inherited unchanged. Checks, lifecycle actions, and
   the built-in shell still receive null stdin.
7. Pi argv no longer contains `-p` or the prompt; Pi receives the prompt on
   stdin under the tests of criterion 5; existing Pi JSONL parsing tests pass
   unchanged.
8. Claude parsing accepts a valid stream and rejects malformed JSON,
   non-object events, a missing `result`, events after `result`, error
   subtypes, `is_error = true`, and empty results, with the listed diagnostic
   fields when present.
9. Codex parsing accepts a valid completed turn and rejects malformed JSON,
   `turn.failed`, `error` events, a missing `turn.completed`, events after
   completion, and missing or empty agent messages, including an earlier
   turn's message followed by a final turn without one.
10. Non-zero exit, timeout, and cancellation behave as for Pi; raw stdout and
    stderr logs are byte-for-byte the child streams in all cases.
11. Reported Claude and Codex permission denials fail the invocation without
    retry, even on otherwise successful runs, non-zero exits, and a later
    malformed line, with count, tool names, and the configuration statement.
    Timeout and interruption keep Pi classification even when denial markers
    were captured. Generic Codex `failed` items do not count as denials.
12. Correction continuations fail before spawning with a backend-named error
    for Pi, Claude, and Codex.
13. Run logs, terminal output, prompts, and workflow behavior for built-in and
    Pi are unchanged apart from Pi's stdin delivery and argv display; no new
    log files are written.
14. A full autonomous workflow test runs with fake `claude` and fake `codex`
    executables in temporary non-Git projects, covering plan, implementation,
    review approval, failure propagation, and a permission-denial stop
    without retry. Tests require no network, credentials, real harness, or
    Git.
15. README, example profiles, and bootstrap skill describe both backends,
    stdin delivery, and permission-denial failure accurately, mirroring the
    Pi documentation without harness-specific security advice.
16. `make check` passes.

## Non-goals

- Any behavior change beyond the three listed in Scope.
- Managing harness installation, login, API keys, or credential storage.
- Overriding, narrowing, or bypassing harness permissions, approvals,
  sandbox, trust, or Git-repository checks, or adding guidance for them.
- New log files, diagnostics channels, telemetry, or prompt guidance.
- Harness-specific security warnings or documentation of native harness
  behavior.
- Provider-side structured output, session resumption, or typed-response
  correction continuations for subprocess backends.
- Arbitrary extra arguments, environment overrides, or per-backend profile
  tables.
- Harness-specific review subcommands (for example `codex exec review`).
- Changing workflow, plan, review, archival, or lifecycle-action semantics.
