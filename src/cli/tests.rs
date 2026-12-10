use clap::{CommandFactory, Parser};

use super::{Cli, WorkflowMode};
use crate::output::ColorMode;

#[test]
fn workflow_output_options_parse_and_are_rejected_for_auth() {
    let workflow = Cli::try_parse_from(["spec-loop", "--verbose", "--color", "always"])
        .expect("workflow options parse");
    assert!(workflow.verbose());
    assert_eq!(workflow.color_mode(), ColorMode::Always);

    let auth = Cli::try_parse_from(["spec-loop", "--color", "auto", "auth", "status"])
        .expect("auth with workflow option parses for explicit rejection");
    assert!(auth.validate_auth_options().is_err());
    let auth_verbose = Cli::try_parse_from(["spec-loop", "--verbose", "auth", "status"])
        .expect("auth with verbose parses for explicit rejection");
    assert!(auth_verbose.validate_auth_options().is_err());
    assert!(Cli::try_parse_from(["spec-loop", "--color", "rainbow"]).is_err());
}

#[test]
fn top_level_help_is_concise_and_keeps_security_warning() {
    let help = Cli::command().render_long_help().to_string();
    let summary = Cli::command().render_help().to_string();

    assert!(help.len() < 3_000, "{help}");
    assert!(
        summary.contains("Autonomously plan and implement"),
        "{summary}"
    );
    assert!(help.contains("Use external sandboxing tools"), "{help}");
    for guidance in [
        "existing plan as approved",
        "independently review a missing plan",
        "same existing-plan-or-create-missing-plan implementation lifecycle",
        "bare `--continue` is redundant",
        "plan-only",
        "requires an existing plan",
        "normal repair behavior",
        "later specs use the normal plan-if-needed",
        "point-in-time queue snapshot",
    ] {
        assert!(help.contains(guidance), "missing {guidance:?} in {help}");
    }
    assert!(!help.contains("1,048,576"), "{help}");
    assert!(!help.contains("Built-in usage reports"), "{help}");
}

#[test]
fn argument_free_implementation_is_autonomous_but_explicit_modes_are_not() {
    let bare = Cli::try_parse_from(["spec-loop"]).expect("bare CLI");
    assert!(bare.is_autonomous());
    assert!(bare.continues_after_completion());

    let compatibility =
        Cli::try_parse_from(["spec-loop", "--continue"]).expect("autonomous compatibility CLI");
    assert!(compatibility.is_autonomous());
    assert!(compatibility.continues_after_completion());
    for presentation_args in [
        vec!["spec-loop", "--dry-run"],
        vec!["spec-loop", "--verbose"],
        vec!["spec-loop", "--color", "always"],
        vec!["spec-loop", "--continue", "--dry-run", "--verbose"],
    ] {
        let parsed = Cli::try_parse_from(presentation_args).expect("presentation options parse");
        assert!(parsed.is_autonomous());
        assert!(parsed.continues_after_completion());
    }

    let explicit = Cli::try_parse_from(["spec-loop", "--spec", "001"]).expect("explicit spec CLI");
    assert!(!explicit.is_autonomous());
    assert!(!explicit.continues_after_completion());

    let plan = Cli::try_parse_from(["spec-loop", "--plan", "--spec", "001"]).expect("plan CLI");
    assert!(!plan.is_autonomous());
    assert!(!plan.continues_after_completion());
}

#[test]
fn workflow_mode_is_a_validated_finite_choice() {
    let implementation = Cli::try_parse_from(["spec-loop"]).expect("default workflow mode");
    assert_eq!(
        implementation.workflow_mode().expect("implementation mode"),
        WorkflowMode::Implement
    );

    let review = Cli::try_parse_from(["spec-loop", "--review", "--spec", "001"])
        .expect("review workflow mode");
    assert_eq!(
        review.workflow_mode().expect("review mode"),
        WorkflowMode::Review
    );
    let plan =
        Cli::try_parse_from(["spec-loop", "--plan", "--spec", "001"]).expect("plan workflow mode");
    assert_eq!(plan.workflow_mode().expect("plan mode"), WorkflowMode::Plan);
    let conflict = Cli::try_parse_from(["spec-loop", "--review", "--plan", "--spec", "001"])
        .expect_err("review and plan are mutually exclusive");
    assert!(
        conflict.to_string().contains("cannot be used"),
        "{conflict}"
    );
    let mut invalid_mode = Cli::try_parse_from(["spec-loop"]).expect("default CLI");
    invalid_mode.mode.review = true;
    invalid_mode.mode.plan = true;
    assert_eq!(
        invalid_mode
            .workflow_mode()
            .expect_err("contradictory workflow choice is rejected")
            .to_string(),
        "configuration error: --review and --plan cannot be used together"
    );
    let auth_conflict = Cli::try_parse_from([
        "spec-loop",
        "auth",
        "login",
        "--account",
        "registration",
        "--new-account",
    ])
    .expect_err("login registration options are mutually exclusive");
    assert!(auth_conflict.to_string().contains("cannot be used"));
}
