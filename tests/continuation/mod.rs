use std::fs;

use super::{Fixture, assert_success, count_lines, shell_quote, write_executable};

#[test]
fn autonomous_invocation_plans_missing_plan_then_completes_in_one_run() {
    let fixture = Fixture::new(false, false);
    fs::remove_file(fixture.root.join(".spec-loop/plans/001.md")).expect("remove plan");

    let output = fixture.run(&[]);

    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    for label in [
        "Stage: process spec 001",
        "Stage: agent plan-author (attempt 1; spec 001)",
        "Stage: agent plan-review (attempt 1; spec 001)",
        "[PASS] Plan approved for spec 001.",
        "Stage: agent implementation (attempt 1; spec 001)",
        "Stage: agent review (attempt 1; spec 001)",
    ] {
        assert!(stdout.contains(label), "missing {label:?} in {stdout}");
    }
    assert_eq!(stdout.matches("Run logs:").count(), 1);
    let roles = fs::read_to_string(&fixture.agent_events)
        .expect("agent events")
        .lines()
        .map(|event| event.split(':').next().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        roles,
        ["plan-author", "plan-review", "implementation", "review"]
    );
    assert_eq!(
        fs::read_to_string(fixture.root.join(".spec-loop/plans/001.md")).expect("authored plan"),
        "# Authored plan\n## Slices\n### First\nImplement the fixture.\n"
    );
}

#[test]
fn autonomous_failures_stop_before_later_spec() {
    let blocked_fixture = Fixture::new(false, true);
    let blocked = blocked_fixture.run_with_env(&[], &[("MODE", "blocked")]);
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("implementation blocked"));
    assert_eq!(
        count_lines(&blocked_fixture.agent_events, "implementation:"),
        1
    );
    assert!(!String::from_utf8_lossy(&blocked.stdout).contains("Stage: process spec 002"));
    assert!(!blocked_fixture.events.exists());

    let check_fixture = Fixture::new(false, true);
    let check_failure = check_fixture.run_with_env(&[], &[("FAIL_CHECK", "1")]);
    assert!(!check_failure.status.success());
    let check_stdout = String::from_utf8_lossy(&check_failure.stdout);
    assert!(check_stdout.contains("[FAIL] Check first for spec 001: failed"));
    assert!(!check_stdout.contains("Stage: process spec 002"));
    assert_eq!(
        count_lines(&check_fixture.agent_events, "implementation:"),
        2
    );
    assert_eq!(count_lines(&check_fixture.agent_events, "review:"), 0);
    let check_events = fs::read_to_string(&check_fixture.events).expect("failed check events");
    assert!(check_events.contains("check-one|"));
    assert!(!check_events.contains("review-success|") && !check_events.contains("finish|"));

    let review_fixture = Fixture::new(false, true);
    let profile_path = review_fixture.root.join(".spec-loop.toml");
    let profile = fs::read_to_string(&profile_path)
        .expect("profile")
        .replace("max_passes = 2", "max_passes = 3");
    fs::write(profile_path, profile).expect("allow three review passes");
    let review_failure = review_fixture.run_with_env(&[], &[("MODE", "review-issues-always")]);
    assert!(!review_failure.status.success());
    assert!(
        String::from_utf8_lossy(&review_failure.stderr).contains("implementation.max_passes limit")
    );
    assert!(!String::from_utf8_lossy(&review_failure.stdout).contains("Stage: process spec 002"));
    assert_eq!(count_lines(&review_fixture.agent_events, "review:"), 3);
    assert_eq!(
        count_lines(&review_fixture.agent_events, "review-audit:"),
        3
    );
    let review_events = fs::read_to_string(&review_fixture.events).expect("review failure events");
    assert!(!review_events.contains("review-success|") && !review_events.contains("finish|"));

    let integrity_fixture = Fixture::new(false, true);
    let integrity = integrity_fixture.run_with_env(&[], &[("MUTATE_PLAN_CHECK", "1")]);
    assert!(!integrity.status.success());
    assert!(
        String::from_utf8_lossy(&integrity.stderr)
            .contains("protected selected plan content changed")
    );
    assert!(!String::from_utf8_lossy(&integrity.stdout).contains("Stage: process spec 002"));
    assert_eq!(
        count_lines(&integrity_fixture.agent_events, "implementation:"),
        1
    );
    let integrity_events = fs::read_to_string(&integrity_fixture.events).expect("integrity events");
    assert!(integrity_events.contains("check-one|"));
    assert!(!integrity_events.contains("review-success|") && !integrity_events.contains("finish|"));
}

#[test]
fn autonomous_repair_feedback_does_not_leak_between_specs() {
    let fixture = Fixture::new(false, true);
    let output = fixture.run_with_env(&[], &[("MODE", "feedback-isolation")]);

    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Stage: agent implementation (attempt 1; spec 002)"));
    assert!(!stdout.contains("Stage: agent implementation (attempt 2; spec 002)"));
    assert_eq!(count_lines(&fixture.agent_events, "implementation:"), 3);
    assert_eq!(count_lines(&fixture.agent_events, "review-audit:"), 1);

    let implementation_prompts = fs::read_to_string(&fixture.prompts)
        .expect("role prompts")
        .split("\n---\n")
        .filter(|prompt| prompt.contains("Implement only selected spec"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let second_spec_prompts = implementation_prompts
        .iter()
        .filter(|prompt| prompt.contains("Selected spec path: specs/002.md"))
        .collect::<Vec<_>>();
    assert_eq!(second_spec_prompts.len(), 1);
    assert!(!second_spec_prompts[0].contains("feedback-sentinel-first-spec"));
    assert!(
        implementation_prompts
            .iter()
            .any(|prompt| prompt.contains("feedback-sentinel-first-spec"))
    );
}

#[test]
fn autonomous_later_candidate_check_executable_fails_before_implementation() {
    let fixture = Fixture::new(false, true);
    fs::write(fixture.root.join("specs/003.md"), "# Spec three\n").expect("write third spec");
    fs::write(
        fixture.root.join(".spec-loop/plans/003.md"),
        "# Approved plan three\n## Slices\n### First\nImplement the fixture.\n",
    )
    .expect("write third plan");
    let tools = fixture.root.join("tools");
    fs::create_dir_all(&tools).expect("create candidate check directory");
    write_executable(
        &tools.join("check-001"),
        &format!(
            "#!/bin/sh\nprintf 'candidate-check:001\\n' >> {}\n",
            shell_quote(&fixture.events)
        ),
    );
    let profile_path = fixture.root.join(".spec-loop.toml");
    let profile = fs::read_to_string(&profile_path).expect("profile");
    let start = profile.find("[[checks]]").expect("check configuration");
    let end = profile
        .find("[[actions.on_review_success]]")
        .expect("action configuration");
    let configured = format!(
        "{}[[checks]]\nname = \"candidate\"\nargv = [\"tools/check-{{spec_id}}\"]\n\n{}",
        &profile[..start],
        &profile[end..]
    );
    fs::write(profile_path, configured).expect("configure per-spec check executable");

    let output = fixture.run(&[]);

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("tools/check-002"));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Stage: process spec 001"));
    assert!(!stdout.contains("Stage: process spec 002"));
    assert!(!stdout.contains("Stage: process spec 003"));
    assert_eq!(count_lines(&fixture.agent_events, "implementation:"), 1);
    assert_eq!(count_lines(&fixture.agent_events, "review:"), 1);
    assert_eq!(count_lines(&fixture.agent_events, "plan-author"), 0);
    let events = fs::read_to_string(&fixture.events).expect("first candidate check event");
    assert!(events.contains("candidate-check:001"));
    assert!(!events.contains("candidate-check:002"));
}

#[test]
fn explicit_spec_continue_starts_at_selected_spec_and_continues_in_order() {
    let fixture = Fixture::new(false, true);
    let output = fixture.run(&["--spec", "001", "--continue"]);

    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let first = stdout
        .find("Stage: process spec 001")
        .expect("selected start");
    let second = stdout
        .find("Stage: process spec 002")
        .expect("continued spec");
    assert!(first < second);
    assert_eq!(count_lines(&fixture.agent_events, "implementation:"), 2);
    assert_eq!(count_lines(&fixture.agent_events, "review:"), 2);
}

#[test]
fn explicit_review_continue_reviews_only_initial_spec_then_implements_later_spec() {
    let fixture = Fixture::new(false, true);
    fs::remove_file(fixture.root.join(".spec-loop/plans/002.md")).expect("remove second plan");

    let output = fixture.run(&["--review", "--spec", "001", "--continue"]);

    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let review_first = stdout
        .find("Stage: agent review (attempt 1; spec 001)")
        .expect("review-first entry");
    let author_second = stdout
        .find("Stage: agent plan-author (attempt 1; spec 002)")
        .expect("later plan author");
    let plan_review_second = stdout
        .find("Stage: agent plan-review (attempt 1; spec 002)")
        .expect("later plan review");
    let implementation_second = stdout
        .find("Stage: agent implementation (attempt 1; spec 002)")
        .expect("later implementation");
    let review_second = stdout
        .find("Stage: agent review (attempt 1; spec 002)")
        .expect("later implementation review");
    assert!(review_first < author_second);
    assert!(author_second < plan_review_second && plan_review_second < implementation_second);
    assert!(implementation_second < review_second);
    assert!(!stdout.contains("Stage: agent implementation (attempt 1; spec 001)"));
    assert_eq!(count_lines(&fixture.agent_events, "plan-author"), 1);
    assert_eq!(count_lines(&fixture.agent_events, "plan-review"), 1);
    assert_eq!(
        fs::read_to_string(fixture.root.join(".spec-loop/plans/002.md")).expect("authored plan"),
        "# Authored plan\n## Slices\n### First\nImplement the fixture.\n"
    );
}
