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
                "# Approved plan\n",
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
        write_profile(&root, &tools, &pi);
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
        "# Authored plan\n"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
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
    assert!(stdout.contains("Dry run — autonomous queue snapshot"));
    assert!(stdout.contains("Maximum calls per plan role: 2 (0 means unlimited)"));
    assert!(stdout.contains("Maximum calls per implementation role: 2 (0 means unlimited)"));
    assert!(!stdout.contains("Maximum calls per role"));
    assert!(stdout.contains("Queue position: 1 of 2\nSpec: 001\nSource: specs/001.md"));
    assert!(stdout.contains("Queue position: 2 of 2\nSpec: 002\nSource: specs/002.md"));
    assert!(stdout.contains(
        "Plan: .spec-loop/plans/001.md (exists; use the approved plan (skip PlanAuthor and PlanReview))"
    ));
    assert!(stdout.contains(
        "Plan: .spec-loop/plans/002.md (missing; run PlanAuthor and independent PlanReview)"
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

fn write_fake_pi(pi: &Path, prompts: &Path, agents: &Path, responses: &Path) {
    let script = format!(
        r#"#!/bin/sh
set -eu
prompt=''
while [ "$#" -gt 0 ]; do case "$1" in -p) prompt="$2"; shift 2 ;; *) shift ;; esac; done
printf '%s\n---\n' "$prompt" >> {}
id=$(printf '%s\n' "$prompt" | sed -n 's#^Selected spec path: specs/\([0-9][0-9]*\)\.md$#\1#p' | head -n 1)
case "$prompt" in
  *'Create or revise selected plan only'*) printf 'plan-author\n' >> {}; if [ "${{PLAN_FAIL-0}}" = 1 ]; then cat {}; else printf '# Authored plan\n' > ".spec-loop/plans/$id.md"; cat {}; fi ;;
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
            json!({"protocol_version":1,"role":"implementation","status":"ready_for_review","summary":"Fixture implementation."}),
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
printf '{name}|%s\n' "$PWD" >> {}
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
printf '{name}|%s\n' "$3" >> {}
[ "${{FAIL_ACTION-0}}" != 1 ]
"#,
                shell_quote(events)
            ),
        );
    }
    write_executable(&tools.join("context"), "#!/bin/sh\nexit 0\n");
}

fn write_profile(root: &Path, tools: &Path, pi: &Path) {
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
backend='pi'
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
        pi.to_string_lossy(),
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
