use std::sync::Arc;

use serde_json::json;

use super::tests::{
    blocker_fixture_with_limits, blocker_response, builtin_workflow_fixture, run_fake_builtin,
};
use crate::prompts::PromptRole;

fn finding(role: PromptRole, correction: &str) -> (PromptRole, String) {
    blocker_response(
        role,
        json!({"status":"issues","findings":[{
            "id":1,"requirement":"Extend existing behavior","location":"plan:5",
            "evidence":"The original path already handles both inputs",
            "violation":"Duplicate implementation","proposed_correction":correction
        }]}),
    )
}

fn audit(role: PromptRole, action: &str) -> (PromptRole, String) {
    blocker_response(
        role,
        json!({"status":"complete","classifications":[{
            "finding_id":1,"classification":"supported","actionability":action,
            "rationale":"Only the existing path is necessary"
        }]}),
    )
}

#[test]
fn only_required_scope_corrections_return_to_the_plan_author() {
    let (_temporary, root) = builtin_workflow_fixture();
    let observed = Arc::default();
    let ready = blocker_response(PromptRole::PlanAuthor, json!({"status":"ready_for_review"}));
    run_fake_builtin(
        &root,
        true,
        vec![
            ready.clone(),
            finding(PromptRole::PlanReview, "Remove duplicate path"),
            audit(PromptRole::PlanAudit, "required"),
            ready,
            blocker_response(
                PromptRole::PlanReview,
                json!({"status":"issues","findings":[{
                    "id":1,"requirement":"Support both inputs","location":"plan:5",
                    "evidence":"Only the existing path remains","violation":"Second path absent",
                    "proposed_correction":"Restore duplicate path"
                }]}),
            ),
            audit(PromptRole::PlanAudit, "not_required"),
        ],
        Arc::clone(&observed),
        &mut None,
    )
    .expect("approve after removing excess work");
    let calls = Arc::try_unwrap(observed).unwrap().into_inner().unwrap();
    assert_eq!(calls.len(), 6);
    assert!(calls[3].1.contains("Remove duplicate path"));
    assert!(calls[5].1.contains("add or restore unnecessary work"));
    assert!(calls[5].1.contains("Restore duplicate path"));
}

const PLAN: &str = "## Slices\n### A\none\n### B\ntwo\n### C\nthree\n";

fn implementation(count: usize) -> (PromptRole, String) {
    blocker_response(
        PromptRole::Implementation,
        json!({"status":"ready_for_review","completed_slices":count,"summary":"Inspected the workspace."}),
    )
}

fn approved(role: PromptRole) -> (PromptRole, String) {
    blocker_response(role, json!({"status":"no_issues","findings":[]}))
}

#[test]
fn each_successor_gets_focused_planning_and_approval_before_implementation() {
    let (_temporary, root) = builtin_workflow_fixture();
    std::fs::write(root.join(".spec-loop/plans/001.md"), PLAN).unwrap();
    let observed = Arc::default();
    let author = blocker_response(PromptRole::PlanAuthor, json!({"status":"ready_for_review"}));
    let review = approved(PromptRole::Review);
    let plan_review = approved(PromptRole::PlanReview);
    run_fake_builtin(
        &root,
        false,
        vec![
            implementation(0),
            review.clone(),
            author.clone(),
            finding(PromptRole::PlanReview, "Reuse A"),
            audit(PromptRole::PlanAudit, "required"),
            author.clone(),
            plan_review.clone(),
            implementation(0),
            finding(PromptRole::Review, "Fix regression in A"),
            audit(PromptRole::ReviewAudit, "required"),
            implementation(0),
            review.clone(),
            author,
            plan_review,
            implementation(0),
            review,
        ],
        Arc::clone(&observed),
        &mut None,
    )
    .expect("complete three slices");
    let calls = Arc::try_unwrap(observed).unwrap().into_inner().unwrap();
    assert_eq!(calls.len(), 16);
    for (index, (role, prompt)) in calls.iter().enumerate() {
        let planning = matches!(
            role,
            PromptRole::PlanAuthor | PromptRole::PlanReview | PromptRole::PlanAudit
        );
        for instruction in [
            "before the next level 1, 2 or 3 heading",
            "Keep shared research and baseline sections byte-for-byte unchanged",
        ] {
            assert_eq!(
                prompt.contains(instruction),
                planning,
                "call {index}: {instruction}"
            );
        }
        let number = match index {
            0..=1 => 1,
            2..=11 => 2,
            _ => 3,
        };
        assert!(
            prompt.contains(&format!("Assigned slice {number}/3")),
            "call {index}"
        );
    }
    assert!(
        calls[1]
            .1
            .contains("Unfinished later slices are not findings")
    );
    assert!(!calls[1].1.contains("full selected specification"));
    assert!(calls[3].1.contains("review only the assigned slice plan"));
    assert!(calls[5].1.contains("Reuse A"));
    assert!(calls[10].1.contains("Fix regression in A"));
    assert!(calls[15].1.contains("full selected specification"));
}

#[test]
fn workspace_report_replans_only_first_incomplete_slice_or_runs_full_review() {
    for count in [2, 3] {
        let (_temporary, root) = builtin_workflow_fixture();
        std::fs::write(root.join(".spec-loop/plans/001.md"), PLAN).unwrap();
        let observed = Arc::default();
        let mut script = vec![implementation(4), implementation(count)];
        if count == 2 {
            script.extend([
                blocker_response(PromptRole::PlanAuthor, json!({"status":"ready_for_review"})),
                approved(PromptRole::PlanReview),
                implementation(0),
            ]);
        }
        script.extend([
            finding(PromptRole::Review, "Fix integration"),
            audit(PromptRole::ReviewAudit, "required"),
            implementation(0),
            approved(PromptRole::Review),
        ]);
        run_fake_builtin(&root, false, script, Arc::clone(&observed), &mut None).unwrap();
        let calls = Arc::try_unwrap(observed).unwrap().into_inner().unwrap();
        assert!(
            calls[1]
                .1
                .contains("completed_slices must be between 0 and 3")
        );
        if count == 2 {
            assert!(calls[2].1.contains("Assigned slice 3/3"));
        } else {
            assert!(calls[2].1.contains("full selected specification"));
        }
        let (_, last) = calls.last().unwrap();
        assert!(last.contains("full selected specification"));
        assert!(!last.contains("Assigned slice"));
    }
}

#[test]
fn planning_role_limits_span_successive_slices() {
    let (_temporary, root) = blocker_fixture_with_limits("builtin", 1, 4);
    std::fs::write(root.join(".spec-loop/plans/001.md"), PLAN).unwrap();
    let observed = Arc::default();
    let error = run_fake_builtin(
        &root,
        false,
        vec![
            implementation(0),
            approved(PromptRole::Review),
            blocker_response(PromptRole::PlanAuthor, json!({"status":"ready_for_review"})),
            approved(PromptRole::PlanReview),
            implementation(0),
            approved(PromptRole::Review),
        ],
        observed,
        &mut None,
    )
    .expect_err("second replan must respect the per-spec limit");
    assert!(
        error
            .to_string()
            .contains("PlanAuthor reached profile plan.max_passes"),
        "{error}"
    );
    assert!(!root.join("finish-ran").exists());
    assert_eq!(
        std::fs::read_to_string(root.join(".spec-loop/plans/001.md")).unwrap(),
        PLAN
    );
}

#[test]
fn review_limit_hint_matches_review_scope() {
    for (plan, expected) in [
        (PLAN, "resume with `--spec 001`"),
        (
            "## Slices\n### Only\nOne change\n",
            "resume with `--review --spec 001`",
        ),
    ] {
        let (_temporary, root) = blocker_fixture_with_limits("builtin", 1, 1);
        std::fs::write(root.join(".spec-loop/plans/001.md"), plan).unwrap();
        let error = run_fake_builtin(
            &root,
            false,
            vec![
                implementation(0),
                (PromptRole::Review, "invalid".to_owned()),
            ],
            Arc::default(),
            &mut None,
        )
        .expect_err("second review attempt must hit the role limit");
        assert!(error.to_string().contains(expected), "{error}");
    }
}
