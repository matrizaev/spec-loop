use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use tempfile::TempDir;

use super::{PiBackend, arguments, parse_jsonl, run_agent};
use crate::backend::{
    AgentBackend, AgentInvocation, BackendContinuation, BackendFailureKind, UsageSnapshot,
};
use crate::config::{AgentConfig, AgentStageConfig, AgentStages, Profile, ThinkingLevel};
use crate::output::{ColorMode, Output};
use crate::prompts::PromptRole;

fn event_json() -> String {
    let message = serde_json::json!({
        "role": "assistant",
        "provider": "test",
        "model": "model",
        "stopReason": "stop",
        "content": [{"type": "text", "text": "done\nSPEC_LOOP_IMPLEMENTATION=READY_FOR_REVIEW"}]
    });
    let message_end = serde_json::json!({"type": "message_end", "message": message});
    let settled = serde_json::json!({"type": "agent_settled", "aborted": false});
    format!("{message_end}\n{settled}\n")
}

#[test]
fn accepts_settled_final_assistant_message() -> Result<(), Box<dyn std::error::Error>> {
    let parsed = parse_jsonl(event_json().as_bytes())?;
    assert_eq!(parsed.selected_model.as_deref(), Some("test/model"));
    assert_eq!(
        parsed
            .response
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty()),
        Some("SPEC_LOOP_IMPLEMENTATION=READY_FOR_REVIEW")
    );
    Ok(())
}

#[test]
fn invocation_delivers_exact_prompt_on_stdin_and_keeps_usage_absent() {
    let temporary = TempDir::new().expect("process fixture");
    let executable = temporary.path().join("fake-pi");
    let argument_log = temporary.path().join("arguments.log");
    let prompt_log = temporary.path().join("prompt.bin");
    let stream = event_json();
    let script = format!(
        "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$@\" > {}\ncat > {}\ncat <<'SPEC_LOOP_RESPONSE'\n{}SPEC_LOOP_RESPONSE\n",
        argument_log.display(),
        prompt_log.display(),
        stream,
    );
    write_executable(&executable, &script);
    let profile = profile_with_executable(&executable);
    let prompt = "- begin with dash\nexact prompt bytes\n";
    let output = Output::new(ColorMode::Never, false);

    let run = run_agent(
        temporary.path(),
        &profile,
        prompt,
        PromptRole::Implementation,
        &Arc::new(AtomicBool::new(false)),
        &output,
    )
    .expect("invoke fake Pi");

    assert_eq!(
        fs::read(prompt_log).expect("captured prompt"),
        prompt.as_bytes()
    );
    assert_eq!(
        fs::read_to_string(argument_log)
            .expect("captured argv")
            .lines()
            .collect::<Vec<_>>(),
        ["--no-session", "--mode", "json"]
    );
    assert!(run.outcome.is_ok());
    assert!(run.usage.is_none());
    assert_eq!(run.stdout, stream.as_bytes());
}

#[test]
fn successful_invocation_with_incomplete_stdin_is_retryable() {
    let temporary = TempDir::new().expect("process fixture");
    let executable = temporary.path().join("fake-pi");
    let stream = event_json();
    let script = format!(
        "#!/bin/sh\nset -eu\nexec 0<&-\ncat <<'SPEC_LOOP_RESPONSE'\n{stream}SPEC_LOOP_RESPONSE\n",
    );
    write_executable(&executable, &script);
    let profile = profile_with_executable(&executable);
    let prompt = "x".repeat(262_144);
    let output = Output::new(ColorMode::Never, false);

    let run = run_agent(
        temporary.path(),
        &profile,
        &prompt,
        PromptRole::Implementation,
        &Arc::new(AtomicBool::new(false)),
        &output,
    )
    .expect("collect fake Pi output");

    assert!(run.outcome.as_ref().is_err_and(|failure| {
        failure.kind() == BackendFailureKind::Retryable
            && failure.to_string().contains("closed stdin")
    }));
}

fn profile_with_executable(executable: &Path) -> Profile {
    let document = format!(
        "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'pi'\nexecutable = {:?}\n",
        executable.to_string_lossy()
    );
    toml::from_str(&document).expect("deserialize Pi test profile")
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).expect("write fake Pi executable");
    let mut permissions = fs::metadata(path)
        .expect("read fake Pi metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).expect("make fake Pi executable");
}

#[test]
fn correction_continuation_is_rejected_before_spawning() {
    let temporary = TempDir::new().expect("process fixture");
    let executable = temporary.path().join("fake-pi");
    let marker = temporary.path().join("spawned");
    let script = format!("#!/bin/sh\nprintf spawned > {}\n", marker.display());
    write_executable(&executable, &script);
    let profile = profile_with_executable(&executable);
    let output = Output::new(ColorMode::Never, false);
    let cancelled = Arc::new(AtomicBool::new(false));

    let error = PiBackend
        .invoke(
            temporary.path(),
            &profile,
            "prompt",
            PromptRole::Implementation,
            &cancelled,
            AgentInvocation {
                continuation: Some(BackendContinuation::new(())),
                output: &output,
                usage_baseline: UsageSnapshot::default(),
            },
        )
        .err()
        .expect("Pi does not resume corrections");

    assert!(error.to_string().contains("Pi backend"));
    assert!(!marker.exists(), "continuation failure must precede spawn");
}

#[test]
fn invocation_preserves_pi_resources_and_adds_only_protocol_arguments() {
    let args = arguments(&AgentConfig::default(), PromptRole::Implementation);
    for resource_option in [
        "--tools",
        "--no-tools",
        "--mcp",
        "--no-mcp",
        "--extension",
        "--no-extensions",
        "--skill",
        "--no-skills",
        "--no-context-files",
        "--approve",
        "--no-approve",
    ] {
        assert!(
            !args.iter().any(|argument| argument == resource_option),
            "{resource_option} unexpectedly passed to Pi"
        );
    }
    assert_eq!(args, ["--no-session", "--mode", "json"]);

    let agent = AgentConfig {
        extra_args: vec!["--no-approve".to_owned(), "--skill".to_owned()],
        ..AgentConfig::default()
    };
    assert_eq!(
        arguments(&agent, PromptRole::Implementation),
        ["--no-session", "--mode", "json", "--no-approve", "--skill"]
    );
}

#[test]
fn stage_overrides_apply_to_every_role_family_and_fall_back_globally() {
    let agent = AgentConfig {
        model: Some("provider/global".to_owned()),
        thinking: Some(ThinkingLevel::Low),
        stages: AgentStages {
            planning: AgentStageConfig {
                model: Some("provider/planning".to_owned()),
                thinking: None,
                context_window_tokens: None,
            },
            implementation: AgentStageConfig {
                model: None,
                thinking: Some(ThinkingLevel::Medium),
                context_window_tokens: None,
            },
            review: AgentStageConfig {
                model: Some("provider/review".to_owned()),
                thinking: Some(ThinkingLevel::High),
                context_window_tokens: None,
            },
        },
        ..AgentConfig::default()
    };
    for role in [PromptRole::PlanAuthor, PromptRole::PlanReview] {
        let args = arguments(&agent, role);
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--model", "provider/planning"])
        );
        assert!(args.windows(2).any(|pair| pair == ["--thinking", "low"]));
    }
    let implementation = arguments(&agent, PromptRole::Implementation);
    assert!(
        implementation
            .windows(2)
            .any(|pair| pair == ["--model", "provider/global"])
    );
    assert!(
        implementation
            .windows(2)
            .any(|pair| pair == ["--thinking", "medium"])
    );
    for role in [PromptRole::PlanAudit, PromptRole::PlanClarification] {
        let args = arguments(&agent, role);
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--model", "provider/planning"])
        );
        assert!(args.windows(2).any(|pair| pair == ["--thinking", "low"]));
    }
    for role in [
        PromptRole::Review,
        PromptRole::ReviewAudit,
        PromptRole::ReviewClarification,
    ] {
        let args = arguments(&agent, role);
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--model", "provider/review"])
        );
        assert!(args.windows(2).any(|pair| pair == ["--thinking", "high"]));
    }
}

#[test]
fn explicit_model_and_thinking_profile_settings_are_passed_through() {
    let agent = AgentConfig {
        model: Some("provider/model".to_owned()),
        thinking: Some(ThinkingLevel::High),
        ..AgentConfig::default()
    };
    let args = arguments(&agent, PromptRole::Implementation);
    assert_eq!(
        args,
        [
            "--no-session",
            "--mode",
            "json",
            "--model",
            "provider/model",
            "--thinking",
            "high",
        ]
    );
}

#[test]
fn rejects_aborted_settlement() {
    let output = event_json().replace("\"aborted\":false", "\"aborted\":true");
    assert!(
        parse_jsonl(output.as_bytes())
            .is_err_and(|error| error.to_string().contains("settlement was aborted"))
    );
}

#[test]
fn rejects_length_stop_reason() {
    let output = event_json().replace("\"stopReason\":\"stop\"", "\"stopReason\":\"length\"");
    assert!(
        parse_jsonl(output.as_bytes())
            .is_err_and(|error| error.to_string().contains("expected `stop`"))
    );
}

#[test]
fn rejects_unsettled_stream() {
    let output = serde_json::json!({
        "type": "message_end",
        "message": {"role":"assistant", "stopReason":"stop", "content":[{"type":"text","text":"done"}]}
    });
    assert!(parse_jsonl(output.to_string().as_bytes()).is_err());
}

#[test]
fn rejects_stale_marked_assistant_message_followed_by_tool_message() {
    let assistant = serde_json::json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "stopReason": "stop",
            "content": [{
                "type": "text",
                "text": "SPEC_LOOP_IMPLEMENTATION=READY_FOR_REVIEW"
            }]
        }
    });
    let tool = serde_json::json!({
        "type": "message_end",
        "message": {
            "role": "toolResult",
            "content": [{"type": "text", "text": "tool completed"}]
        }
    });
    let settled = serde_json::json!({"type": "agent_settled", "aborted": false});
    let output = format!("{assistant}\n{tool}\n{settled}\n");
    assert!(parse_jsonl(output.as_bytes()).is_err_and(|error| {
        error
            .to_string()
            .contains("contains no final assistant message")
    }));
}

#[test]
fn rejects_error_events_even_when_stream_settles() {
    let output = format!(
        "{}\n{}\n",
        serde_json::json!({"type":"error", "message":"failed"}),
        serde_json::json!({"type":"agent_settled", "aborted":false})
    );
    assert!(parse_jsonl(output.as_bytes()).is_err());
}

#[test]
fn rejects_events_after_settlement() {
    let output = format!(
        "{}\n{}\n",
        serde_json::json!({"type":"agent_settled", "aborted": false}),
        serde_json::json!({"type":"turn_end"})
    );
    assert!(parse_jsonl(output.as_bytes()).is_err());
}
