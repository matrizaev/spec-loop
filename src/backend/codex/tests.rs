use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use tempfile::TempDir;

use super::{CodexBackend, arguments, parse_jsonl, run_agent};
use crate::backend::{
    AgentBackend, AgentInvocation, BackendContinuation, BackendFailureKind, UsageSnapshot,
};
use crate::config::{AgentConfig, AgentStageConfig, AgentStages, Profile, ThinkingLevel};
use crate::output::{ColorMode, Output};
use crate::prompts::PromptRole;

fn completed_stream(text: &str) -> String {
    format!(
        "{}\n{}\n{}\n",
        r#"{"type":"turn.started"}"#,
        serde_json::json!({
            "type": "item.completed",
            "item": {"type": "agent_message", "text": text}
        }),
        r#"{"type":"turn.completed"}"#,
    )
}

#[test]
fn parses_completed_turn_and_keeps_model_fields_absent() {
    let parsed = parse_jsonl(completed_stream("codex answer").as_bytes());
    let response = parsed.outcome.expect("valid Codex stream");
    assert_eq!(response.response, "codex answer");
    assert_eq!(response.selected_model, None);
    assert_eq!(response.response_model, None);
}

#[test]
fn rejects_malformed_non_object_failed_error_and_missing_completion() {
    for stream in [
        "{malformed\n".to_owned(),
        "[]\n".to_owned(),
        format!(
            "{}\n",
            r#"{"type":"turn.failed","error":{"message":"failed"}}"#
        ),
        format!(
            "{}\n",
            r#"{"type":"error","error":{"message":"top-level"}}"#
        ),
        format!("{}\n", r#"{"type":"turn.started"}"#),
    ] {
        assert!(
            parse_jsonl(stream.as_bytes()).outcome.is_err(),
            "stream should fail: {stream:?}"
        );
    }
    let failed = parse_jsonl(
        format!(
            "{}\n",
            r#"{"type":"turn.failed","error":{"message":"failed reason"}}"#
        )
        .as_bytes(),
    );
    assert!(
        failed
            .outcome
            .expect_err("failed turn")
            .to_string()
            .contains("failed reason")
    );
}

#[test]
fn rejects_events_after_completion_and_empty_or_missing_agent_messages() {
    for stream in [
        format!(
            "{}\n{}\n",
            completed_stream("answer").trim_end(),
            r#"{"type":"unknown.after"}"#
        ),
        format!("{}\n", completed_stream("  ").trim_end()),
        format!(
            "{}\n{}\n",
            r#"{"type":"turn.started"}"#, r#"{"type":"turn.completed"}"#
        ),
        format!(
            "{}\n{}\n{}\n",
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.completed","item":{"type":"agent_message"}}"#,
            r#"{"type":"turn.completed"}"#
        ),
        format!(
            "{}\n{}\n",
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"stale"}}"#
        ),
        format!(
            "{}\n{}\n{}\n",
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.completed","item":{"type":"command_execution"}}"#,
            r#"{"type":"turn.completed"}"#
        ),
    ] {
        assert!(
            parse_jsonl(stream.as_bytes()).outcome.is_err(),
            "stream should fail: {stream:?}"
        );
    }
}

#[test]
fn selects_last_agent_message_only_from_final_completed_turn() {
    let stream = format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
        r#"{"type":"turn.started"}"#,
        serde_json::json!({"type":"item.completed","item":{"type":"agent_message","text":"first"}}),
        r#"{"type":"turn.completed"}"#,
        r#"{"type":"turn.started"}"#,
        serde_json::json!({"type":"item.completed","item":{"type":"agent_message","text":"final first"}}),
        serde_json::json!({"type":"item.completed","item":{"type":"agent_message","text":"final last"}}),
        r#"{"type":"turn.completed"}"#,
    );
    let parsed = parse_jsonl(stream.as_bytes());
    assert_eq!(
        parsed.outcome.expect("valid multi-turn stream").response,
        "final last"
    );

    let final_turn_without_message = format!(
        "{}\n{}\n{}\n{}\n{}\n",
        r#"{"type":"turn.started"}"#,
        serde_json::json!({"type":"item.completed","item":{"type":"agent_message","text":"stale"}}),
        r#"{"type":"turn.completed"}"#,
        r#"{"type":"turn.started"}"#,
        r#"{"type":"turn.completed"}"#,
    );
    assert!(
        parse_jsonl(final_turn_without_message.as_bytes())
            .outcome
            .is_err()
    );
}

#[test]
fn ignores_unknown_event_types_and_fields() {
    let stream = format!(
        "{}\n{}\n{}\n{}\n",
        r#"{"type":"future.event","anything":true}"#,
        r#"{"type":"turn.started","future_field":7}"#,
        serde_json::json!({
            "type": "item.completed",
            "item": {"type": "agent_message", "text": "accepted", "future_field": 7}
        }),
        r#"{"type":"turn.completed"}"#,
    );
    let parsed = parse_jsonl(stream.as_bytes());
    assert_eq!(
        parsed.outcome.expect("unknown data is ignored").response,
        "accepted"
    );
}

#[test]
fn only_explicit_completed_declined_command_is_a_permission_denial() {
    let declined = parse_jsonl(
        format!(
            "{}\n",
            serde_json::json!({
                "type": "item.completed",
                "item": {"type": "command_execution", "status": "declined"}
            })
        )
        .as_bytes(),
    );
    assert_eq!(declined.denials.count, 1);

    let failed = parse_jsonl(
        format!(
            "{}\n",
            serde_json::json!({
                "type": "item.completed",
                "item": {"type": "command_execution", "status": "failed"}
            })
        )
        .as_bytes(),
    );
    assert_eq!(failed.denials.count, 0);
}

#[test]
fn denial_after_turn_failure_is_collected_without_replacing_failure() {
    let stream = format!(
        "{}\n{}\n",
        serde_json::json!({
            "type": "turn.failed",
            "error": {"message": "turn failed first"}
        }),
        serde_json::json!({
            "type": "item.completed",
            "item": {"type": "command_execution", "status": "declined"}
        })
    );
    let parsed = parse_jsonl(stream.as_bytes());
    let error = parsed.outcome.expect_err("turn failure is retained");
    assert!(error.to_string().contains("turn failed first"));
    assert_eq!(parsed.denials.count, 1);
}

#[test]
fn denial_before_malformed_line_is_retained() {
    let stream = format!(
        "{}\n{{broken\n",
        serde_json::json!({
            "type": "item.completed",
            "item": {"type": "command_execution", "status": "declined"}
        })
    );
    let parsed = parse_jsonl(stream.as_bytes());
    assert!(parsed.outcome.is_err());
    assert_eq!(parsed.denials.count, 1);
}

#[test]
fn command_arguments_are_exact_and_config_is_one_argv_item() {
    let defaults = AgentConfig::default();
    assert_eq!(
        arguments(&defaults, PromptRole::Implementation).expect("default argv"),
        ["exec", "--json", "--ephemeral", "-"]
    );
    let configured = AgentConfig {
        model: Some("o4-mini".to_owned()),
        thinking: Some(ThinkingLevel::Off),
        extra_args: vec![
            "--config".to_owned(),
            "approval_policy=\"never\"".to_owned(),
        ],
        ..AgentConfig::default()
    };
    assert_eq!(
        arguments(&configured, PromptRole::Implementation).expect("configured argv"),
        [
            "exec",
            "--json",
            "--ephemeral",
            "--model",
            "o4-mini",
            "-c",
            "model_reasoning_effort=\"none\"",
            "--config",
            "approval_policy=\"never\"",
            "-"
        ]
    );
}

#[test]
fn invocation_delivers_prompt_on_stdin_and_preserves_raw_streams() {
    let temporary = TempDir::new().expect("temporary project");
    let executable = temporary.path().join("fake-codex");
    let arguments_file = temporary.path().join("arguments.log");
    let prompt_file = temporary.path().join("prompt.bin");
    let cwd_file = temporary.path().join("working-directory");
    let stream = completed_stream("codex answer");
    write_executable(
        &executable,
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$@\" > {}\nprintf '%s' \"$PWD\" > {}\ncat > {}\ncat <<'SPEC_LOOP_STREAM'\n{}SPEC_LOOP_STREAM\n",
            arguments_file.display(),
            cwd_file.display(),
            prompt_file.display(),
            stream,
        ),
    );
    let profile = profile_with_executable(&executable);
    let prompt = "- prompt bytes\n";
    let output = run_agent(
        temporary.path(),
        &profile,
        prompt,
        PromptRole::Implementation,
        &Arc::new(AtomicBool::new(false)),
        &Output::new(ColorMode::Never, false),
    )
    .expect("run fake Codex");

    assert_eq!(
        fs::read(prompt_file).expect("prompt capture"),
        prompt.as_bytes()
    );
    assert_eq!(
        fs::read_to_string(cwd_file).expect("working directory capture"),
        temporary.path().to_string_lossy()
    );
    assert_eq!(
        fs::read_to_string(arguments_file)
            .expect("argv capture")
            .lines()
            .collect::<Vec<_>>(),
        ["exec", "--json", "--ephemeral", "-"]
    );
    assert!(output.outcome.is_ok());
    assert_eq!(output.stdout, stream.as_bytes());
    assert_eq!(output.stderr.as_slice(), b"");
    assert!(output.usage.is_none());
}

#[test]
fn declined_command_is_fatal_even_with_later_parse_error_and_nonzero_exit() {
    let temporary = TempDir::new().expect("temporary project");
    let executable = temporary.path().join("fake-codex");
    let raw = format!(
        "{}\n{}\n{{broken\n",
        serde_json::json!({
            "type": "turn.failed",
            "error": {"message": "turn failed before denial"}
        }),
        serde_json::json!({
            "type": "item.completed",
            "item": {"type": "command_execution", "status": "declined"}
        })
    );
    write_executable(
        &executable,
        &format!(
            "#!/bin/sh\ncat >/dev/null\nprintf '%s' '{}'\nprintf failure >&2\nexit 7\n",
            raw.replace('\'', "'\\''")
        ),
    );
    let profile = profile_with_executable(&executable);
    let run = run_agent(
        temporary.path(),
        &profile,
        "prompt",
        PromptRole::Implementation,
        &Arc::new(AtomicBool::new(false)),
        &Output::new(ColorMode::Never, false),
    )
    .expect("collect fake result");
    let failure = run.outcome.expect_err("denial stops execution");
    assert_eq!(failure.kind(), BackendFailureKind::Fatal);
    assert!(failure.to_string().contains("1 permission denial"));
    assert!(failure.to_string().contains("command_execution"));
    assert!(failure.to_string().contains("user's Codex configuration"));
    assert_eq!(run.stdout, raw.as_bytes());
    assert_eq!(run.stderr, b"failure");
}

#[test]
fn correction_continuation_fails_before_spawning() {
    let temporary = TempDir::new().expect("temporary project");
    let executable = temporary.path().join("fake-codex");
    let marker = temporary.path().join("spawned");
    write_executable(
        &executable,
        &format!("#!/bin/sh\nprintf spawned > {}\n", marker.display()),
    );
    let profile = profile_with_executable(&executable);
    let error = CodexBackend
        .invoke(
            temporary.path(),
            &profile,
            "prompt",
            PromptRole::Implementation,
            &Arc::new(AtomicBool::new(false)),
            AgentInvocation {
                continuation: Some(BackendContinuation::new(())),
                output: &Output::new(ColorMode::Never, false),
                usage_baseline: UsageSnapshot::default(),
            },
        )
        .err()
        .expect("Codex cannot resume typed correction");
    assert!(error.to_string().contains("Codex backend"));
    assert!(!marker.exists());
}

fn profile_with_executable(executable: &Path) -> Profile {
    let document = format!(
        "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'codex'\nexecutable = {:?}\n",
        executable.to_string_lossy()
    );
    toml::from_str(&document).expect("deserialize Codex test profile")
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).expect("write fake Codex executable");
    let mut permissions = fs::metadata(path)
        .expect("read fake executable metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).expect("mark fake executable");
}

#[test]
fn arguments_apply_stage_model_and_effort() {
    let agent = AgentConfig {
        stages: AgentStages {
            review: AgentStageConfig {
                model: Some("stage-model".to_owned()),
                thinking: Some(ThinkingLevel::Max),
                ..AgentStageConfig::default()
            },
            ..AgentStages::default()
        },
        ..AgentConfig::default()
    };
    assert_eq!(
        arguments(&agent, PromptRole::Review).expect("stage argv"),
        [
            "exec",
            "--json",
            "--ephemeral",
            "--model",
            "stage-model",
            "-c",
            "model_reasoning_effort=\"max\"",
            "-"
        ]
    );
}

#[test]
fn successful_run_with_declined_command_is_fatal() {
    let temporary = TempDir::new().expect("temporary project");
    let executable = temporary.path().join("fake-codex");
    let stream = format!(
        "{}\n{}\n{}\n{}\n",
        r#"{"type":"turn.started"}"#,
        serde_json::json!({
            "type": "item.completed",
            "item": {"type": "command_execution", "status": "declined"}
        }),
        serde_json::json!({
            "type": "item.completed",
            "item": {"type": "agent_message", "text": "finished"}
        }),
        r#"{"type":"turn.completed"}"#,
    );
    write_executable(
        &executable,
        &format!(
            "#!/bin/sh\ncat >/dev/null\nprintf '%s' '{}'\n",
            stream.replace('\'', "'\\''")
        ),
    );
    let run = run_agent(
        temporary.path(),
        &profile_with_executable(&executable),
        "prompt",
        PromptRole::Implementation,
        &Arc::new(AtomicBool::new(false)),
        &Output::new(ColorMode::Never, false),
    )
    .expect("collect Codex response");
    let failure = run.outcome.expect_err("declined action is fatal");
    assert_eq!(failure.kind(), BackendFailureKind::Fatal);
    assert!(failure.to_string().contains("1 permission denial"));
    assert!(failure.to_string().contains("command_execution"));
}

#[test]
fn timeout_and_cancellation_keep_their_classification_with_denial_output() {
    let temporary = TempDir::new().expect("temporary project");
    let executable = temporary.path().join("fake-codex");
    let marker = temporary.path().join("started");
    let denial = serde_json::json!({
        "type": "item.completed",
        "item": {"type": "command_execution", "status": "declined"}
    })
    .to_string();
    write_executable(
        &executable,
        &format!(
            "#!/bin/sh\ncat >/dev/null\nprintf '%s\\n' '{}'\nprintf stderr-sentinel >&2\nprintf started > {}\nsleep 30\n",
            denial,
            marker.display()
        ),
    );

    let mut timeout_profile = profile_with_executable(&executable);
    timeout_profile.agent.timeout_seconds = Some(1);
    let timed = run_agent(
        temporary.path(),
        &timeout_profile,
        "prompt",
        PromptRole::Implementation,
        &Arc::new(AtomicBool::new(false)),
        &Output::new(ColorMode::Never, false),
    )
    .expect("collect timed Codex process");
    assert_eq!(timed.stdout, format!("{denial}\n").as_bytes());
    assert_eq!(timed.stderr, b"stderr-sentinel");
    let timeout_failure = timed.outcome.expect_err("timeout remains retryable");
    assert_eq!(timeout_failure.kind(), BackendFailureKind::Retryable);
    assert!(timeout_failure.to_string().contains("timed out"));

    fs::remove_file(&marker).expect("clear timeout marker before cancellation");
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancellation = Arc::clone(&cancelled);
    let root = temporary.path().to_path_buf();
    let profile = profile_with_executable(&executable);
    let child = std::thread::spawn(move || {
        run_agent(
            &root,
            &profile,
            "prompt",
            PromptRole::Implementation,
            &cancellation,
            &Output::new(ColorMode::Never, false),
        )
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !marker.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
    let interrupted = child
        .join()
        .expect("join cancelled Codex invocation")
        .expect("collect interrupted output");
    assert_eq!(interrupted.stdout, format!("{denial}\n").as_bytes());
    assert_eq!(interrupted.stderr, b"stderr-sentinel");
    let failure = interrupted
        .outcome
        .expect_err("interruption is not denial-fatal");
    assert_eq!(failure.kind(), BackendFailureKind::Retryable);
    assert!(failure.to_string().contains("interrupted"));
}

#[test]
fn invalid_utf8_after_a_declined_command_preserves_the_denial() {
    let mut stream = format!(
        "{}\n",
        serde_json::json!({
            "type": "item.completed",
            "item": {"type": "command_execution", "status": "declined"}
        })
    )
    .into_bytes();
    stream.extend_from_slice(&[0xff, b'\n']);
    let parsed = parse_jsonl(&stream);
    assert!(parsed.outcome.is_err());
    assert_eq!(parsed.denials.count, 1);
}

#[test]
fn successful_stream_with_nonzero_exit_remains_retryable_and_keeps_raw_bytes() {
    let temporary = TempDir::new().expect("temporary project");
    let executable = temporary.path().join("fake-codex");
    let stream = completed_stream("valid response");
    write_executable(
        &executable,
        &format!(
            "#!/bin/sh\ncat >/dev/null\nprintf '%s' '{}'\nprintf failure >&2\nexit 7\n",
            stream.replace('\'', "'\\''")
        ),
    );
    let run = run_agent(
        temporary.path(),
        &profile_with_executable(&executable),
        "prompt",
        PromptRole::Implementation,
        &Arc::new(AtomicBool::new(false)),
        &Output::new(ColorMode::Never, false),
    )
    .expect("collect nonzero Codex process");
    let failure = run
        .outcome
        .expect_err("nonzero exit beats successful-looking output");
    assert_eq!(failure.kind(), BackendFailureKind::Retryable);
    assert!(
        failure
            .to_string()
            .contains("Codex exited with exit status: 7")
    );
    assert_eq!(run.stdout, stream.as_bytes());
    assert_eq!(run.stderr, b"failure");
}

#[test]
fn successful_stream_with_incomplete_prompt_delivery_is_retryable() {
    let temporary = TempDir::new().expect("temporary project");
    let executable = temporary.path().join("fake-codex");
    let stream = completed_stream("valid response");
    write_executable(
        &executable,
        &format!(
            "#!/bin/sh\nexec 0<&-\nprintf '%s' '{}'\n",
            stream.replace('\'', "'\\''")
        ),
    );
    let run = run_agent(
        temporary.path(),
        &profile_with_executable(&executable),
        &"x".repeat(262_144),
        PromptRole::Implementation,
        &Arc::new(AtomicBool::new(false)),
        &Output::new(ColorMode::Never, false),
    )
    .expect("collect incomplete Codex process");
    let failure = run
        .outcome
        .expect_err("prompt must be delivered completely");
    assert_eq!(failure.kind(), BackendFailureKind::Retryable);
    assert!(failure.to_string().contains("closed stdin"));
}
