#![cfg(unix)]
#![forbid(unsafe_code)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::json;
use tempfile::TempDir;

struct Fixture {
    temporary: TempDir,
    root: PathBuf,
    agents: PathBuf,
    prompts: PathBuf,
    events: PathBuf,
}

impl Fixture {
    fn new(spec_count: usize) -> Self {
        let temporary = TempDir::new().expect("fixture temp directory");
        let root = temporary.path().join("project");
        let tools = temporary.path().join("tools");
        let responses = temporary.path().join("responses");
        for directory in [
            root.join("specs"),
            root.join(".spec-loop/plans"),
            tools.clone(),
            responses.clone(),
        ] {
            fs::create_dir_all(directory).expect("fixture directory");
        }
        for number in 1..=spec_count {
            let id = format!("{number:03}");
            fs::write(
                root.join(format!("specs/{id}.md")),
                format!("# Spec {id}\n"),
            )
            .expect("spec file");
            fs::write(
                root.join(format!(".spec-loop/plans/{id}.md")),
                "# Approved plan\n## Slices\n### First\nImplement the fixture.\n",
            )
            .expect("plan file");
        }
        let agents = temporary.path().join("agents.log");
        let prompts = temporary.path().join("prompts.log");
        let events = temporary.path().join("events.log");
        let pi = tools.join("fake-pi");
        write_fake_pi(&pi, &prompts, &agents, &responses);
        write_responses(&responses);
        write_commands(&tools, &events);
        write_profile(&root, &tools, &pi, "pi");
        Self {
            temporary,
            root,
            agents,
            prompts,
            events,
        }
    }

    fn run(&self, args: &[&str], environment: &[(&str, &str)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_spec-loop"));
        command.args(args).current_dir(&self.root);
        for (key, value) in environment {
            command.env(key, value);
        }
        command.output().expect("run spec-loop")
    }
}

#[test]
fn bare_missing_plan_is_planned_reviewed_then_implemented_in_one_run() {
    let fixture = Fixture::new(1);
    fs::remove_file(fixture.root.join(".spec-loop/plans/001.md")).expect("remove plan");

    let output = fixture.run(&[], &[]);

    success(&output);
    assert_eq!(
        fs::read_to_string(fixture.root.join(".spec-loop/plans/001.md")).expect("new plan"),
        "# Authored plan\n## Slices\n### First\nImplement the fixture.\n"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Pi command argv:"));
    assert!(
        !stdout.contains("Create or revise selected plan only"),
        "the stdin prompt must not appear in displayed command output"
    );
    for label in [
        "Stage: agent plan-author (attempt 1; spec 001)",
        "Stage: agent plan-review (attempt 1; spec 001)",
        "[PASS] Plan approved for spec 001.",
        "Stage: agent implementation (attempt 1; spec 001)",
        "Stage: agent review (attempt 1; spec 001)",
    ] {
        assert!(stdout.contains(label), "missing {label}: {stdout}");
    }
    assert_eq!(stdout.matches("Run logs:").count(), 1);
    assert_eq!(
        fs::read_to_string(&fixture.agents)
            .expect("agent events")
            .lines()
            .collect::<Vec<_>>(),
        [
            "plan-author",
            "plan-review",
            "implementation:001",
            "review:001"
        ]
    );
}

#[test]
fn review_continue_reviews_initial_spec_then_plans_and_implements_later_spec() {
    let fixture = Fixture::new(2);
    fs::remove_file(fixture.root.join(".spec-loop/plans/002.md")).expect("remove second plan");

    let output = fixture.run(&["--review", "--spec", "001", "--continue"], &[]);

    success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("Stage: agent implementation (attempt 1; spec 001)"));
    assert!(!stdout.contains("Stage: agent plan-author (attempt 1; spec 001)"));
    for label in [
        "Stage: agent plan-author (attempt 1; spec 002)",
        "Stage: agent plan-review (attempt 1; spec 002)",
        "Stage: agent implementation (attempt 1; spec 002)",
    ] {
        assert!(stdout.contains(label), "missing {label}: {stdout}");
    }
}

#[test]
fn later_candidate_check_is_validated_before_its_agent_invocation() {
    let fixture = Fixture::new(3);
    let check = fixture.temporary.path().join("tools/check-001");
    write_executable(&check, "#!/bin/sh\nexit 0\n");
    let profile_path = fixture.root.join(".spec-loop.toml");
    let profile = fs::read_to_string(&profile_path).expect("profile");
    let original = format!(
        "{:?}",
        fixture
            .temporary
            .path()
            .join("tools/check-one")
            .to_string_lossy()
    );
    let templated = format!(
        "{:?}",
        fixture
            .temporary
            .path()
            .join("tools/check-{spec_id}")
            .to_string_lossy()
    );
    fs::write(profile_path, profile.replacen(&original, &templated, 1)).expect("template check");

    let output = fixture.run(&[], &[]);

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("check-002"));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Stage: process spec 001"));
    assert!(!stdout.contains("Stage: process spec 002"));
    assert_eq!(
        fs::read_to_string(&fixture.agents)
            .expect("agent events")
            .matches("implementation:")
            .count(),
        1
    );
}

#[test]
fn plan_author_failure_does_not_continue_to_later_spec() {
    let fixture = Fixture::new(2);
    fs::remove_file(fixture.root.join(".spec-loop/plans/001.md")).expect("remove first plan");

    let output = fixture.run(&[], &[("PLAN_FAIL", "1")]);

    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Stage: agent plan-author (attempt 1; spec 001)"));
    assert!(!stdout.contains("Stage: process spec 002"));
    assert_eq!(
        fs::read_to_string(&fixture.agents)
            .expect("agents")
            .matches("plan-author")
            .count(),
        2
    );
    assert!(!fixture.events.exists());
}

#[test]
fn failing_implementation_check_or_completion_action_stops_queue() {
    for (key, value) in [
        ("IMPL_FAIL", "1"),
        ("FAIL_CHECK", "1"),
        ("FAIL_ACTION", "1"),
        ("REVIEW_FAIL", "1"),
        ("MODE", "persistent-findings"),
        ("CHECK_MUTATE", "spec"),
        ("CHECK_MUTATE", "plan"),
    ] {
        let fixture = Fixture::new(2);
        let output = fixture.run(&[], &[(key, value)]);
        assert!(!output.status.success(), "{key} unexpectedly succeeded");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.contains("Stage: process spec 002"),
            "{key}: {stdout}"
        );
        assert!(
            !fs::read_to_string(&fixture.events)
                .unwrap_or_default()
                .contains("|002")
        );
    }
}

#[test]
fn repair_feedback_is_isolated_between_specs() {
    let fixture = Fixture::new(2);

    let output = fixture.run(&[], &[("MODE", "finding-repair")]);

    success(&output);
    let prompts = fs::read_to_string(&fixture.prompts).expect("prompts");
    let implementation_prompts = prompts
        .split("\n---\n")
        .filter(|prompt| prompt.contains("Implement only selected spec"))
        .collect::<Vec<_>>();
    assert!(implementation_prompts.len() >= 3);
    assert!(implementation_prompts[1].contains("UNIQUE-FIRST-SPEC-FEEDBACK"));
    assert!(implementation_prompts[2].contains("specs/002.md"));
    assert!(!implementation_prompts[2].contains("UNIQUE-FIRST-SPEC-FEEDBACK"));
}

#[test]
fn explicit_selected_spec_continue_processes_queue_after_selected_spec() {
    let fixture = Fixture::new(2);

    let output = fixture.run(&["--spec", "001", "--continue"], &[]);

    success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Stage: process spec 001"));
    assert!(stdout.contains("Stage: process spec 002"));
}

#[test]
fn autonomous_dry_run_reports_complete_queue_without_side_effects() {
    let fixture = Fixture::new(2);
    let missing_plan = fixture.root.join(".spec-loop/plans/002.md");
    fs::remove_file(&missing_plan).expect("remove second plan");

    let output = fixture.run(&["--dry-run"], &[]);

    success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let note = "Between slices, PlanAuthor replans the next slice and PlanReview reviews it";
    assert!(stdout.contains(note));
    let selected = fixture.run(&["--spec", "001", "--dry-run"], &[]);
    success(&selected);
    assert!(String::from_utf8_lossy(&selected.stdout).contains(note));
    assert!(stdout.contains("Dry run — autonomous queue snapshot"));
    assert!(stdout.contains("Maximum calls per plan role: 2 (0 means unlimited)"));
    assert!(stdout.contains("Maximum calls per implementation role: 2 (0 means unlimited)"));
    assert!(!stdout.contains("Maximum calls per role"));
    assert!(stdout.contains("Queue position: 1 of 2\nSpec: 001\nSource: specs/001.md"));
    assert!(stdout.contains("Queue position: 2 of 2\nSpec: 002\nSource: specs/002.md"));
    assert!(stdout.contains("Plan: .spec-loop/plans/001.md (exists, use as approved on entry)"));
    assert!(stdout.contains(
        "Plan: .spec-loop/plans/002.md (missing, run PlanAuthor and independent PlanReview)"
    ));
    assert_eq!(stdout.matches("Archive destination: disabled").count(), 2);
    assert_eq!(stdout.matches("Check \"first\"").count(), 2);
    assert_eq!(stdout.matches("Check \"second\"").count(), 2);
    assert_eq!(
        stdout
            .matches("Action on_review_success \"record reviewed spec\"")
            .count(),
        2
    );
    assert_eq!(
        stdout
            .matches("Action on_finish \"record finished spec\"")
            .count(),
        2
    );
    assert_eq!(stdout.matches("timeout=unlimited").count(), 8);
    let review_success = fixture.temporary.path().join("tools/review-success");
    let finish = fixture.temporary.path().join("tools/finish");
    for id in ["001", "002"] {
        assert!(stdout.contains(&format!(
            "argv=[{:?}, \"{id}\"]",
            review_success.to_string_lossy()
        )));
        assert!(stdout.contains(&format!("argv=[{:?}, \"{id}\"]", finish.to_string_lossy())));
    }
    assert!(stdout.contains("point-in-time queue snapshot does not reserve specifications"));
    assert!(!stdout.contains("Run logs:"));
    assert!(!fixture.agents.exists());
    assert!(!fixture.events.exists());
    assert!(!missing_plan.exists());

    fs::remove_file(fixture.root.join("specs/001.md")).expect("remove first spec");
    fs::remove_file(fixture.root.join("specs/002.md")).expect("remove second spec");
    let empty = fixture.run(&["--dry-run"], &[]);

    success(&empty);
    let empty_stdout = String::from_utf8_lossy(&empty.stdout);
    assert!(empty_stdout.contains("No eligible specifications are available"));
    assert!(!empty_stdout.contains("Dry run — autonomous queue snapshot"));
    assert!(!fixture.agents.exists());
    assert!(!fixture.events.exists());
}

#[test]
fn autonomous_dry_run_fails_closed_on_later_candidate_resources() {
    let fixture = Fixture::new(2);
    let project_tools = fixture.root.join("tools");
    fs::create_dir_all(&project_tools).expect("create project tools directory");
    write_executable(&project_tools.join("check-001"), "#!/bin/sh\nexit 0\n");

    let profile_path = fixture.root.join(".spec-loop.toml");
    let profile = fs::read_to_string(&profile_path).expect("read profile");
    let check_one = fixture.temporary.path().join("tools/check-one");
    let profile = profile.replacen(
        &format!("{:?}", check_one.to_string_lossy()),
        "\"tools/check-{spec_id}\"",
        1,
    );
    fs::write(profile_path, profile).expect("configure candidate-specific check");

    let output = fixture.run(&["--dry-run"], &[]);

    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stdout.contains("Dry run — autonomous queue snapshot"));
    assert!(!stdout.contains("Queue position:"));
    assert!(stderr.contains("check \"first\" executable was not found or is not executable"));
    assert!(stderr.contains("tools/check-002"));
    assert!(!fixture.agents.exists());
    assert!(!fixture.events.exists());
}

#[test]
fn claude_and_codex_complete_the_full_autonomous_workflow() {
    for backend in ["claude", "codex"] {
        assert_backend_full_workflow(backend);
    }
}

fn assert_backend_full_workflow(backend: &str) {
    let fixture = Fixture::new(1);
    fs::remove_file(fixture.root.join(".spec-loop/plans/001.md")).expect("remove plan");
    let executable = configure_fake_backend(&fixture, backend);
    let output = fixture.run(&[], &[("HARNESS_SENTINEL", "inherited-value")]);

    assert_successful_backend_stages(backend, &fixture, &output);
    assert_backend_invocations(backend, &fixture);
    assert_configured_commands_received_eof(&fixture);
    assert_successful_backend_logs(backend, &output);
    assert!(executable.is_file());
}

fn assert_successful_backend_stages(backend: &str, fixture: &Fixture, output: &Output) {
    success(output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let display_name = backend_display_name(backend);
    assert!(
        stdout.contains(&format!("{display_name} command argv:")),
        "{stdout}"
    );
    assert!(
        !stdout.contains("Create or revise selected plan only"),
        "the stdin prompt must not appear in displayed output"
    );
    for label in [
        "Stage: agent plan-author (attempt 1; spec 001)",
        "Stage: agent plan-review (attempt 1; spec 001)",
        "[PASS] Plan approved for spec 001.",
        "Stage: agent implementation (attempt 1; spec 001)",
        "Stage: agent review (attempt 1; spec 001)",
        "[PASS] Review approved for spec 001.",
    ] {
        assert!(
            stdout.contains(label),
            "{backend}: missing {label}: {stdout}"
        );
    }
    assert_eq!(
        fs::read_to_string(fixture.root.join(".spec-loop/plans/001.md")).expect("authored plan"),
        "# Authored plan\n## Slices\n### First\nImplement the fixture.\n"
    );
    assert_eq!(
        fs::read_to_string(&fixture.agents)
            .expect("agent stages")
            .lines()
            .collect::<Vec<_>>(),
        [
            "plan-author",
            "plan-review",
            "implementation:001",
            "review:001"
        ]
    );
    let prompts = fs::read_to_string(&fixture.prompts).expect("captured stdin prompts");
    for expected in [
        "Create or revise selected plan only",
        "Independently review plan against selected spec",
        "Implement only selected spec",
        "Independently review current workspace",
    ] {
        assert!(prompts.contains(expected), "missing prompt {expected}");
    }
}

fn assert_backend_invocations(backend: &str, fixture: &Fixture) {
    let expected_args = match backend {
        "claude" => "-p --output-format stream-json --verbose --no-session-persistence",
        "codex" => "exec --json --ephemeral -",
        _ => panic!("unsupported fake backend {backend}"),
    };
    let invocations = fs::read_to_string(fixture.temporary.path().join("invocations.log"))
        .expect("fake harness invocations");
    assert_eq!(invocations.lines().count(), 4, "{invocations}");
    for invocation in invocations.lines() {
        assert_eq!(
            invocation,
            format!("{}|inherited-value|{expected_args}", fixture.root.display())
        );
    }
}

fn assert_configured_commands_received_eof(fixture: &Fixture) {
    let events = fs::read_to_string(&fixture.events).expect("check/action events");
    assert!(events.lines().count() >= 4, "{events}");
    assert!(
        events.lines().all(|event| event.ends_with("|stdin-eof")),
        "configured checks and actions must receive null stdin: {events}"
    );
    for name in ["check-one", "check-two", "review-success", "finish"] {
        assert!(events.contains(name), "missing {name}: {events}");
    }
}

fn assert_successful_backend_logs(backend: &str, output: &Output) {
    let logs = run_log_directory(output);
    for (call, role, response_name) in [
        (1, "plan-author", "plan-author"),
        (2, "plan-review", "plan-review"),
        (3, "implementation", "implementation"),
        (6, "review", "review"),
    ] {
        assert_eq!(
            fs::read(logs.join(format!("agent-{call:04}-{role}.stdout.jsonl")))
                .expect("raw backend stdout log"),
            backend_stream(backend, response_name, false),
            "{backend} raw stdout for {role}"
        );
        assert_eq!(
            fs::read(logs.join(format!("agent-{call:04}-{role}.stderr.log")))
                .expect("raw stderr log"),
            Vec::<u8>::new()
        );
    }
    fs::remove_dir_all(logs).expect("remove workflow logs");
}

#[test]
fn claude_and_codex_propagate_failures_and_stop_on_permission_denial_without_retry() {
    for backend in ["claude", "codex"] {
        assert_backend_failure_propagates(backend);
        assert_backend_denial_stops_without_retry(backend);
    }
}

fn assert_backend_failure_propagates(backend: &str) {
    let fixture = Fixture::new(1);
    fs::remove_file(fixture.root.join(".spec-loop/plans/001.md")).expect("remove plan");
    configure_fake_backend(&fixture, backend);
    let output = fixture.run(&[], &[("BACKEND_FAIL", "implementation")]);
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&format!(
            "{} exited with exit status: 7",
            backend_display_name(backend)
        )),
        "{stdout}"
    );
    assert!(stdout.contains("Stage: agent implementation (attempt 1; spec 001)"));
    assert!(!stdout.contains("Stage: agent review (attempt 1; spec 001)"));
    assert_eq!(
        fs::read_to_string(&fixture.agents)
            .expect("failure agent events")
            .lines()
            .filter(|line| *line == "implementation:001")
            .count(),
        2,
        "ordinary non-zero subprocess failures follow the existing retry policy"
    );
    let logs = run_log_directory(&output);
    for call in [3, 4] {
        assert_eq!(
            fs::read(logs.join(format!("agent-{call:04}-implementation.stdout.jsonl")))
                .expect("failed child stdout log"),
            backend_failure_stream(backend)
        );
        assert_eq!(
            fs::read(logs.join(format!("agent-{call:04}-implementation.stderr.log")))
                .expect("failed child stderr log"),
            b"fixture failure stderr\n"
        );
    }
    assert!(
        !fixture.events.exists(),
        "failed implementation must not run later checks/actions"
    );
    fs::remove_dir_all(logs).expect("remove failure logs");
}

fn assert_backend_denial_stops_without_retry(backend: &str) {
    let fixture = Fixture::new(1);
    fs::remove_file(fixture.root.join(".spec-loop/plans/001.md")).expect("remove plan");
    configure_fake_backend(&fixture, backend);
    let output = fixture.run(&[], &[("BACKEND_DENY", "implementation")]);
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("1 permission denial"), "{stdout}");
    assert!(
        stdout.contains(&format!(
            "user's {} configuration",
            backend_display_name(backend)
        )),
        "{stdout}"
    );
    let reported_tool = if backend == "codex" {
        "command_execution"
    } else {
        "Bash"
    };
    assert!(stdout.contains(reported_tool), "{stdout}");
    assert!(!stdout.contains("Stage: agent review (attempt 1; spec 001)"));
    assert_eq!(
        fs::read_to_string(&fixture.agents)
            .expect("denial agent events")
            .lines()
            .filter(|line| *line == "implementation:001")
            .count(),
        1,
        "fatal permission denial must not retry"
    );
    assert!(
        !fixture.events.exists(),
        "denial must prevent checks and lifecycle actions"
    );
    let logs = run_log_directory(&output);
    assert_eq!(
        fs::read(logs.join("agent-0003-implementation.stdout.jsonl"))
            .expect("denial raw stdout log"),
        backend_stream(backend, "implementation", true)
    );
    assert_eq!(
        fs::read(logs.join("agent-0003-implementation.stderr.log")).expect("denial raw stderr log"),
        Vec::<u8>::new()
    );
    assert_denial_log_inventory(&logs);
    fs::remove_dir_all(logs).expect("remove denial logs");
}

fn assert_denial_log_inventory(logs: &Path) {
    let filenames = fs::read_dir(logs)
        .expect("read denial logs")
        .map(|entry| {
            entry
                .expect("log entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        filenames,
        [
            "agent-0001-plan-author.response.json",
            "agent-0001-plan-author.stderr.log",
            "agent-0001-plan-author.stdout.jsonl",
            "agent-0002-plan-review.response.json",
            "agent-0002-plan-review.stderr.log",
            "agent-0002-plan-review.stdout.jsonl",
            "agent-0003-implementation.stderr.log",
            "agent-0003-implementation.stdout.jsonl",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        "backends use only the existing raw stream and typed-response log files"
    );
}

fn backend_display_name(backend: &str) -> &'static str {
    match backend {
        "claude" => "Claude",
        "codex" => "Codex",
        _ => panic!("unsupported fake backend {backend}"),
    }
}

fn configure_fake_backend(fixture: &Fixture, backend: &str) -> PathBuf {
    let tools = fixture.temporary.path().join("tools");
    let responses = fixture.temporary.path().join("responses");
    let executable = tools.join(backend);
    write_backend_responses(&responses);
    write_fake_backend(
        backend,
        &executable,
        &fixture.prompts,
        &fixture.agents,
        &fixture.temporary.path().join("invocations.log"),
        &responses,
    );
    write_profile(&fixture.root, &tools, &executable, backend);
    executable
}

fn write_backend_responses(responses: &Path) {
    for (name, value) in [
        (
            "plan-author",
            json!({"protocol_version":1,"role":"plan_author","status":"ready_for_review"}),
        ),
        (
            "plan-review",
            json!({"protocol_version":1,"role":"plan_review","status":"no_issues","findings":[]}),
        ),
        (
            "implementation",
            json!({"protocol_version":1,"role":"implementation","completed_slices":0,"status":"ready_for_review","summary":"Fixture implementation."}),
        ),
        (
            "review",
            json!({"protocol_version":1,"role":"review","status":"no_issues","findings":[]}),
        ),
    ] {
        let typed_response = value.to_string();
        let encoded_response =
            serde_json::to_string(&typed_response).expect("encode response string");
        fs::write(responses.join(format!("backend-{name}")), encoded_response)
            .expect("backend response file");
    }
}

fn write_fake_backend(
    backend: &str,
    executable: &Path,
    prompts: &Path,
    agents: &Path,
    invocations: &Path,
    responses: &Path,
) {
    let code = match backend {
        "claude" => {
            r#"response=$(cat "$response_file")
if [ "$deny" = 1 ]; then
  printf '{"type":"result","subtype":"success","is_error":false,"result":%s,"permission_denials":[{"tool_name":"Bash","tool_use_id":"tool-1","tool_input":{}}]}\n' "$response"
else
  printf '{"type":"result","subtype":"success","is_error":false,"result":%s}\n' "$response"
fi
"#
        }
        "codex" => {
            r#"if [ "$deny" = 1 ]; then
  printf '%s\n' '{"type":"turn.started"}' '{"type":"item.completed","item":{"type":"command_execution","command":"printf denied","status":"declined"}}' '{"type":"turn.failed","error":{"message":"action declined"}}'
else
  response=$(cat "$response_file")
  printf '%s\n' '{"type":"turn.started"}'
  printf '{"type":"item.completed","item":{"type":"agent_message","text":%s}}\n' "$response"
  printf '%s\n' '{"type":"turn.completed"}'
fi
"#
        }
        _ => panic!("unsupported fake backend {backend}"),
    };
    let script = format!(
        r#"#!/bin/sh
set -eu
prompt=$(cat)
printf '%s\n---\n' "$prompt" >> {}
printf '%s|%s|%s\n' "$PWD" "${{HARNESS_SENTINEL-}}" "$*" >> {}
for argument do
  case "$argument" in
    *'Selected spec path:'*|*'Create or revise selected plan only'*) exit 93 ;;
  esac
done
id=$(printf '%s\n' "$prompt" | sed -n 's#^Selected spec path: specs/\([0-9][0-9]*\)\.md$#\1#p' | head -n 1)
case "$prompt" in
  *'Create or revise selected plan only'*) stage=plan-author; response_file={}; printf 'plan-author\n' >> {}; printf '# Authored plan\n## Slices\n### First\nImplement the fixture.\n' > ".spec-loop/plans/$id.md" ;;
  *'Independently review plan against selected spec'*) stage=plan-review; response_file={}; printf 'plan-review\n' >> {} ;;
  *'Implement only selected spec'*) stage=implementation; response_file={}; printf 'implementation:%s\n' "$id" >> {} ;;
  *'Independently review current workspace'*) stage=review; response_file={}; printf 'review:%s\n' "$id" >> {} ;;
  *) exit 94 ;;
esac
if [ "${{BACKEND_FAIL-}}" = "$stage" ]; then
  printf '%s\n' '{{"type":"fixture_failure"}}'
  printf '%s\n' 'fixture failure stderr' >&2
  exit 7
fi
deny=0
if [ "${{BACKEND_DENY-}}" = "$stage" ]; then deny=1; fi
{}
"#,
        shell_quote(prompts),
        shell_quote(invocations),
        shell_quote(&responses.join("backend-plan-author")),
        shell_quote(agents),
        shell_quote(&responses.join("backend-plan-review")),
        shell_quote(agents),
        shell_quote(&responses.join("backend-implementation")),
        shell_quote(agents),
        shell_quote(&responses.join("backend-review")),
        shell_quote(agents),
        code,
    );
    write_executable(executable, &script);
}

fn backend_stream(backend: &str, response_name: &str, denial: bool) -> Vec<u8> {
    let response = match response_name {
        "plan-author" => json!({"protocol_version":1,"role":"plan_author","status":"ready_for_review"}),
        "plan-review" => json!({"protocol_version":1,"role":"plan_review","status":"no_issues","findings":[]}),
        "implementation" => json!({"protocol_version":1,"role":"implementation","completed_slices":0,"status":"ready_for_review","summary":"Fixture implementation."}),
        "review" => json!({"protocol_version":1,"role":"review","status":"no_issues","findings":[]}),
        _ => panic!("unknown fake response {response_name}"),
    }
    .to_string();
    let encoded = serde_json::to_string(&response).expect("encode backend response");
    match (backend, denial) {
        ("claude", true) => format!(
            "{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":{encoded},\"permission_denials\":[{{\"tool_name\":\"Bash\",\"tool_use_id\":\"tool-1\",\"tool_input\":{{}}}}]}}\n"
        ),
        ("claude", false) => format!(
            "{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":{encoded}}}\n"
        ),
        ("codex", true) => concat!(
            "{\"type\":\"turn.started\"}\n",
            "{\"type\":\"item.completed\",\"item\":{\"type\":\"command_execution\",\"command\":\"printf denied\",\"status\":\"declined\"}}\n",
            "{\"type\":\"turn.failed\",\"error\":{\"message\":\"action declined\"}}\n"
        )
        .to_owned(),
        ("codex", false) => format!(
            "{{\"type\":\"turn.started\"}}\n{{\"type\":\"item.completed\",\"item\":{{\"type\":\"agent_message\",\"text\":{encoded}}}}}\n{{\"type\":\"turn.completed\"}}\n"
        ),
        _ => panic!("unsupported fake backend {backend}"),
    }
    .into_bytes()
}

fn backend_failure_stream(backend: &str) -> Vec<u8> {
    match backend {
        "claude" | "codex" => b"{\"type\":\"fixture_failure\"}\n".to_vec(),
        _ => panic!("unsupported fake backend {backend}"),
    }
}

fn run_log_directory(output: &Output) -> PathBuf {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let path = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Run logs: "))
        .expect("workflow run-log path");
    PathBuf::from(path)
}

fn write_fake_pi(pi: &Path, prompts: &Path, agents: &Path, responses: &Path) {
    let script = format!(
        r#"#!/bin/sh
set -eu
prompt=$(cat)
printf '%s\n---\n' "$prompt" >> {}
id=$(printf '%s\n' "$prompt" | sed -n 's#^Selected spec path: specs/\([0-9][0-9]*\)\.md$#\1#p' | head -n 1)
case "$prompt" in
  *'Create or revise selected plan only'*) printf 'plan-author\n' >> {}; if [ "${{PLAN_FAIL-0}}" = 1 ]; then cat {}; else printf '# Authored plan\n## Slices\n### First\nImplement the fixture.\n' > ".spec-loop/plans/$id.md"; cat {}; fi ;;
  *'Independently review plan against selected spec'*) printf 'plan-review\n' >> {}; cat {} ;;
  *'Implement only selected spec'*) printf 'implementation:%s\n' "$id" >> {}; if [ "${{IMPL_FAIL-0}}" = 1 ]; then cat {}; else cat {}; fi ;;
  *'Audit only supplied implementation-review findings'*) printf 'audit:%s\n' "$id" >> {}; if [ "${{REVIEW_FAIL-0}}" = 1 ]; then cat {}; else cat {}; fi ;;
  *'Independently review current workspace'*) printf 'review:%s\n' "$id" >> {}; if [ "${{REVIEW_FAIL-0}}" = 1 ]; then cat {}; elif [ "${{MODE-}}" = persistent-findings ]; then cat {}; elif [ "${{MODE-}}" = finding-repair ] && [ ! -f review-once ]; then touch review-once; cat {}; else cat {}; fi ;;
  *) exit 23 ;;
esac
"#,
        shell_quote(prompts),
        shell_quote(agents),
        shell_quote(&responses.join("malformed")),
        shell_quote(&responses.join("plan-ready")),
        shell_quote(agents),
        shell_quote(&responses.join("plan-clear")),
        shell_quote(agents),
        shell_quote(&responses.join("malformed")),
        shell_quote(&responses.join("implementation-ready")),
        shell_quote(agents),
        shell_quote(&responses.join("audit-confirmed")),
        shell_quote(&responses.join("audit-supported")),
        shell_quote(agents),
        shell_quote(&responses.join("review-blocked")),
        shell_quote(&responses.join("review-issues")),
        shell_quote(&responses.join("review-issues")),
        shell_quote(&responses.join("review-clear")),
    );
    write_executable(pi, &script);
}

fn write_responses(responses: &Path) {
    for (name, value) in [
        (
            "plan-ready",
            json!({"protocol_version":1,"role":"plan_author","status":"ready_for_review"}),
        ),
        (
            "plan-clear",
            json!({"protocol_version":1,"role":"plan_review","status":"no_issues","findings":[]}),
        ),
        (
            "implementation-ready",
            json!({"protocol_version":1,"role":"implementation","completed_slices":0,"status":"ready_for_review","summary":"Fixture implementation."}),
        ),
        (
            "review-clear",
            json!({"protocol_version":1,"role":"review","status":"no_issues","findings":[]}),
        ),
        (
            "review-blocked",
            json!({"protocol_version":1,"role":"review","status":"blocked","reason":"The review fixture is blocked."}),
        ),
        (
            "audit-confirmed",
            json!({"protocol_version":1,"role":"review_audit","status":"adjudicated","adjudication":{"outcome":"confirmed","rationale":"The review blocker is required.","evidence":"The review response is blocked.","requirement":"review approval","prerequisite":"external approval","unavailable_reason":"not available","required_input":"approval"}}),
        ),
        (
            "review-issues",
            json!({"protocol_version":1,"role":"review","status":"issues","findings":[{"id":1,"requirement":"UNIQUE-FIRST-SPEC-FEEDBACK","location":"generated.txt","evidence":"fixture","violation":"UNIQUE-FIRST-SPEC-FEEDBACK","proposed_correction":"repair"}]}),
        ),
        (
            "audit-supported",
            json!({"protocol_version":1,"role":"review_audit","status":"complete","classifications":[{"finding_id":1,"classification":"supported","actionability":"required","rationale":"A repair is required."}]}),
        ),
    ] {
        fs::write(responses.join(name), response(&value.to_string())).expect("response file");
    }
    fs::write(responses.join("malformed"), "not JSON\n").expect("malformed response");
}

fn write_commands(tools: &Path, events: &Path) {
    for name in ["check-one", "check-two"] {
        write_executable(
            &tools.join(name),
            &format!(
                r#"#!/bin/sh
input=$(cat)
[ -z "$input" ] || exit 91
printf '{name}|%s|stdin-eof\n' "$PWD" >> {}
if [ "${{CHECK_MUTATE-}}" = spec ]; then printf 'mutated spec\n' > specs/001.md; fi
if [ "${{CHECK_MUTATE-}}" = plan ]; then printf 'mutated plan\n' > .spec-loop/plans/001.md; fi
[ "${{FAIL_CHECK-0}}" != 1 ]
"#,
                shell_quote(events)
            ),
        );
    }
    for name in ["review-success", "finish"] {
        write_executable(
            &tools.join(name),
            &format!(
                r#"#!/bin/sh
input=$(cat)
[ -z "$input" ] || exit 92
printf '{name}|stdin-eof\n' >> {}
[ "${{FAIL_ACTION-0}}" != 1 ]
"#,
                shell_quote(events)
            ),
        );
    }
    write_executable(&tools.join("context"), "#!/bin/sh\nexit 0\n");
}

fn write_profile(root: &Path, tools: &Path, executable: &Path, backend: &str) {
    let profile = format!(
        r"schema_version=3
[specs]
active_globs=['specs/*.md']
id_regex='^specs/(?P<id>[0-9]+)\.md$'
ordering='numeric'
selection='next'
[plan]
path_template='.spec-loop/plans/{{spec_id}}.md'
max_passes=2
[agent]
backend={:?}
executable={:?}
[implementation]
max_passes=2
[review.context]
argv=[{:?}]
[[checks]]
name='first'
argv=[{:?}]
[[checks]]
name='second'
argv=[{:?}]
[[actions.on_review_success]]
name='record reviewed spec'
argv=[{:?}, '{{spec_id}}']
[[actions.on_finish]]
name='record finished spec'
argv=[{:?}, '{{spec_id}}']
",
        backend,
        executable.to_string_lossy(),
        tools.join("context").to_string_lossy(),
        tools.join("check-one").to_string_lossy(),
        tools.join("check-two").to_string_lossy(),
        tools.join("review-success").to_string_lossy(),
        tools.join("finish").to_string_lossy(),
    );
    fs::write(root.join(".spec-loop.toml"), profile).expect("profile");
}

fn response(value: &str) -> String {
    let event = json!({"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":value}]}});
    format!("{event}\n{{\"type\":\"agent_settled\",\"aborted\":false}}\n")
}

fn write_executable(path: &Path, contents: &str) {
    fs::write(path, contents).expect("write executable");
    let mut permissions = fs::metadata(path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).expect("permissions");
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn focused_plan_revision_reuses_delivered_work_before_second_implementation() {
    let fixture = Fixture::new(1);
    let plan = fixture.root.join(".spec-loop/plans/001.md");
    let initial = "## Slices\n### A\nImplement helper\n### B\nCreate helper\n";
    fs::write(&plan, initial).unwrap();
    let responses = fixture.temporary.path().join("responses");
    write_executable(
        &fixture.temporary.path().join("tools/fake-pi"),
        &format!(
            r#"#!/bin/sh
set -eu
prompt=$(cat)
plan=.spec-loop/plans/001.md
case "$prompt" in
  *'Implement only selected spec'*'Assigned slice 1/2'*)
    printf 'Reuse helper\n' > helper
    role=implementation-ready ;;
  *'Create or revise selected plan only'*'Assigned slice 2/2'*)
    sed '/Create helper/d' "$plan" > revised
    cat helper >> revised
    cat revised > "$plan"
    role=plan-ready ;;
  *'Independently review plan against selected spec'*'Assigned slice 2/2'*)
    grep -q 'Reuse helper' "$plan"
    role=plan-clear ;;
  *'Implement only selected spec'*'Assigned slice 2/2'*)
    grep -q 'Reuse helper' "$plan"
    role=implementation-ready ;;
  *'Independently review current workspace'*) role=review-clear ;;
  *) exit 23 ;;
esac
printf '%s\n' "$role" >> {}
cat {}/"$role"
"#,
            shell_quote(&fixture.agents),
            shell_quote(&responses)
        ),
    );
    let output = fixture.run(&[], &[]);
    success(&output);
    assert_eq!(
        fs::read_to_string(&plan).unwrap(),
        initial.replace("Create", "Reuse")
    );
    assert_eq!(
        fs::read_to_string(&fixture.agents).unwrap(),
        "implementation-ready\nreview-clear\nplan-ready\nplan-clear\nimplementation-ready\nreview-clear\n"
    );
    let events = fs::read_to_string(&fixture.events).unwrap();
    assert_eq!(events.matches("check-one|").count(), 2);
    assert_eq!(events.matches("finish|").count(), 1);
}

#[test]
fn unusable_plan_requires_explicit_revision_without_running_implementation() {
    let fixture = Fixture::new(1);
    let plan = fixture.root.join(".spec-loop/plans/001.md");
    let original = "## Slices\n```\n### Example\nbody\n```\n";
    fs::write(&plan, original).unwrap();
    let output = fixture.run(&["--spec", "001"], &[]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--plan --spec 001"));
    assert_eq!(fs::read_to_string(&plan).unwrap(), original);
    assert!(!fixture.agents.exists());
    assert!(!fixture.events.exists());
    success(&fixture.run(&["--plan", "--spec", "001"], &[]));
}
