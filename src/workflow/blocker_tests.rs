use std::fs;
use std::sync::{Arc, Mutex};

use serde_json::json;

use super::tests::{
    adjudication_response, blocker_auditor, blocker_fixture_with_limits, blocker_initial,
    blocker_response, reviewer_blocked, run_fake_builtin,
};
use crate::prompts::PromptRole;

#[cfg(unix)]
#[test]
fn pass_limits_are_separate_for_plan_and_implementation_roles() {
    let no_issues = blocker_response(
        PromptRole::PlanReview,
        json!({"status":"no_issues","findings":[]}),
    );
    for (reviewer, plan_limit, implementation_limit) in [
        (PromptRole::PlanReview, 1, 0),
        (PromptRole::Review, 0, 1),
        (PromptRole::PlanReview, 0, 1),
    ] {
        let planning = reviewer == PromptRole::PlanReview;
        let (_temporary, root) =
            blocker_fixture_with_limits("builtin", plan_limit, implementation_limit);
        let mut responses = vec![
            blocker_initial(reviewer),
            reviewer_blocked(reviewer),
            adjudication_response(blocker_auditor(reviewer), "unsupported"),
        ];
        responses.extend((planning && implementation_limit == 1).then_some(no_issues.clone()));
        let mut logs = None;
        let result = run_fake_builtin(&root, planning, responses, Arc::default(), &mut logs);
        if planning && implementation_limit == 1 {
            result.expect("implementation.max_passes must not cap plan roles");
        } else {
            let field = if planning {
                "plan.max_passes"
            } else {
                "implementation.max_passes"
            };
            let error = result.expect_err("stop without approval").to_string();
            assert!(error.contains(field), "{error}");
        }
        fs::remove_dir_all(logs.expect("run logs")).expect("remove test logs");
    }
}

#[cfg(unix)]
#[test]
fn implementation_role_retries_are_unlimited_when_implementation_max_passes_is_zero() {
    let (_temporary, root) = blocker_fixture_with_limits("builtin", 1, 0);
    let responses = vec![
        blocker_response(
            PromptRole::Implementation,
            json!({
                "status":"ready_for_review",
                "summary":"Malformed response.",
                "extra":"forces a typed-response retry"
            }),
        ),
        blocker_response(
            PromptRole::Implementation,
            json!({"status":"ready_for_review","completed_slices":0,"summary":"Corrected response."}),
        ),
        blocker_response(
            PromptRole::Review,
            json!({"status":"no_issues","findings":[]}),
        ),
    ];
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut logs = None;

    run_fake_builtin(&root, false, responses, Arc::clone(&calls), &mut logs)
        .expect("zero implementation.max_passes must permit repeated implementation calls");

    let calls = calls.lock().expect("calls");
    assert_eq!(
        calls.iter().map(|(role, _)| *role).collect::<Vec<_>>(),
        [
            PromptRole::Implementation,
            PromptRole::Implementation,
            PromptRole::Review,
        ]
    );
    assert!(calls[1].1.contains("Typed response failed validation"));
    drop(calls);
    fs::remove_dir_all(logs.expect("run logs")).expect("remove test logs");
}

#[cfg(unix)]
#[test]
fn renewed_blockers_are_audited_and_attempt_limits_preserve_prior_effects() {
    for reviewer in [PromptRole::PlanReview, PromptRole::Review] {
        for limit in [1, 4] {
            let (plan_limit, implementation_limit) = if reviewer == PromptRole::PlanReview {
                (limit, 0)
            } else {
                (0, limit)
            };
            let (_temporary, root) =
                blocker_fixture_with_limits("builtin", plan_limit, implementation_limit);
            let auditor = blocker_auditor(reviewer);
            let mut responses = vec![
                blocker_initial(reviewer),
                reviewer_blocked(reviewer),
                adjudication_response(auditor, "unsupported"),
            ];
            if limit > 1 {
                responses.extend([
                    reviewer_blocked(reviewer),
                    adjudication_response(auditor, "ambiguous"),
                ]);
            }
            let calls = Arc::new(Mutex::new(Vec::new()));
            let mut logs = None;
            let error = run_fake_builtin(
                &root,
                reviewer == PromptRole::PlanReview,
                responses,
                Arc::clone(&calls),
                &mut logs,
            )
            .expect_err("stop without approval");
            assert!(error.to_string().contains(if limit == 1 {
                if reviewer == PromptRole::PlanReview {
                    "plan.max_passes limit"
                } else {
                    "implementation.max_passes limit"
                }
            } else {
                "adjudication remains ambiguous"
            }));
            assert_eq!(
                calls.lock().expect("calls").len(),
                if limit == 1 { 3 } else { 5 }
            );
            assert!(root.join("specs/001.md").is_file());
            for marker in ["success-ran", "finish-ran", "archive/001.md"] {
                assert!(!root.join(marker).exists());
            }
            if reviewer == PromptRole::Review {
                assert_eq!(
                    fs::read_to_string(root.join("checks-ran")).expect("check effects"),
                    "x"
                );
            }
            fs::remove_dir_all(logs.expect("run logs")).expect("remove test logs");
        }
    }
}
