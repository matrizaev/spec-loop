use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use tempfile::TempDir;

use super::{ClaudeBackend, arguments, parse_jsonl, run_agent};
use crate::backend::{
    AgentBackend, AgentInvocation, BackendContinuation, BackendFailureKind, UsageSnapshot,
};
use crate::config::{AgentConfig, AgentStageConfig, AgentStages, Profile, ThinkingLevel};
use crate::output::{ColorMode, Output};
use crate::prompts::PromptRole;

fn success_stream() -> String {
    format!(
        "{}\n{}\n{}\n",
        r#"{"type":"system","subtype":"init","model":"claude-selected"}"#,
        r#"{"type":"assistant","message":{"model":"claude-response"}}"#,
        r#"{"type":"result","subtype":"success","is_error":false,"result":"complete"}"#,
    )
}

#[test]
fn parses_success_and_differing_response_model() {
    let parsed = parse_jsonl(success_stream().as_bytes());
    let response = parsed.outcome.expect("valid Claude stream");
    assert_eq!(response.response, "complete");
    assert_eq!(response.selected_model.as_deref(), Some("claude-selected"));
    assert_eq!(response.response_model.as_deref(), Some("claude-response"));
    assert_eq!(parsed.denials.count, 0);
}

#[test]
fn rejects_malformed_non_object_missing_result_and_post_result_events() {
    for stream in [
        "{malformed\n".to_owned(),
        "[]\n".to_owned(),
        r#"{"type":4}"#.to_owned(),
        r#"{"type":"system","subtype":"init"}"#.to_owned(),
        format!(
            "{}\n{}\n",
            r#"{"type":"result","subtype":"success","is_error":false,"result":"ok"}"#,
            r#"{"type":"system","subtype":"late"}"#
        ),
    ] {
        let parsed = parse_jsonl(stream.as_bytes());
        assert!(parsed.outcome.is_err(), "stream should fail: {stream:?}");
    }
}

#[test]
fn event_after_result_includes_result_diagnostics() {
    let stream = format!(
        "{}\n{}\n",
        r#"{"type":"result","subtype":"success","is_error":false,"result":"complete","stop_reason":"stop","terminal_reason":"normal","api_error_status":200}"#,
        r#"{"type":"system","subtype":"late"}"#,
    );
    let error = parse_jsonl(stream.as_bytes())
        .outcome
        .expect_err("event after result")
        .to_string();
    assert!(error.contains("event at line 2"), "{error}");
    for diagnostic in [
        "subtype=\"success\"",
        "stop_reason=\"stop\"",
        "terminal_reason=\"normal\"",
        "api_error_status=200",
    ] {
        assert!(
            error.contains(diagnostic),
            "missing {diagnostic} from {error}"
        );
    }
}

#[test]
fn rejects_failed_and_empty_results_with_available_diagnostic_fields() {
    for (event, diagnostic) in [
        (
            r#"{"type":"result","subtype":"error_max_turns","is_error":true,"result":"stopped","stop_reason":"max_turns","terminal_reason":"limit","api_error_status":429}"#,
            "api_error_status=429",
        ),
        (
            r#"{"type":"result","subtype":"success","is_error":false,"result":"  "}"#,
            "subtype=\"success\"",
        ),
        (
            r#"{"type":"result","subtype":"success","is_error":false}"#,
            "subtype=\"success\"",
        ),
    ] {
        let parsed = parse_jsonl(format!("{event}\n").as_bytes());
        let error = parsed
            .outcome
            .expect_err("invalid result event")
            .to_string();
        assert!(error.contains("line 1"), "{error}");
        assert!(error.contains(diagnostic), "{error}");
    }
}

#[test]
fn final_permission_denials_are_authoritative_and_system_events_are_fallback() {
    let authoritative = format!(
        "{}\n{}\n",
        r#"{"type":"system","subtype":"permission_denied","tool_name":"Edit"}"#,
        r#"{"type":"result","subtype":"success","is_error":false,"result":"no","permission_denials":[{"tool_name":"Bash","tool_use_id":"tool-1","tool_input":{}}]}"#,
    );
    let parsed = parse_jsonl(authoritative.as_bytes());
    assert_eq!(parsed.denials.count, 1);
    assert_eq!(parsed.denials.tool_names, ["Bash"]);

    let fallback = format!(
        "{}\n{}\n",
        r#"{"type":"system","subtype":"permission_denied","tool_name":"Bash"}"#,
        r#"{"type":"result","subtype":"success","is_error":false,"result":"denied"}"#,
    );
    let parsed = parse_jsonl(fallback.as_bytes());
    assert_eq!(parsed.denials.count, 1);
    assert_eq!(parsed.denials.tool_names, ["Bash"]);
}

#[test]
fn denial_before_malformed_line_is_retained() {
    let stream = format!(
        "{}\n{{broken\n",
        r#"{"type":"system","subtype":"permission_denied","tool_name":"Bash"}"#
    );
    let parsed = parse_jsonl(stream.as_bytes());
    assert!(parsed.outcome.is_err());
    assert_eq!(parsed.denials.count, 1);
    assert_eq!(parsed.denials.tool_names, ["Bash"]);
}

#[test]
fn command_arguments_are_exact_and_never_contain_prompt() {
    let defaults = AgentConfig::default();
    assert_eq!(
        arguments(&defaults, PromptRole::Implementation).expect("default argv"),
        [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence"
        ]
    );
    let configured = AgentConfig {
        model: Some("sonnet".to_owned()),
        thinking: Some(ThinkingLevel::Xhigh),
        extra_args: vec!["--dangerously-skip-permissions".to_owned()],
        ..AgentConfig::default()
    };
    assert_eq!(
        arguments(&configured, PromptRole::Implementation).expect("configured argv"),
        [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--model",
            "sonnet",
            "--effort",
            "xhigh",
            "--dangerously-skip-permissions"
        ]
    );
}

#[test]
fn invocation_delivers_prompt_on_stdin_and_preserves_raw_streams() {
    let temporary = TempDir::new().expect("temporary project");
    let executable = temporary.path().join("fake-claude");
    let arguments_file = temporary.path().join("arguments.log");
    let prompt_file = temporary.path().join("prompt.bin");
    let cwd_file = temporary.path().join("working-directory");
    let stream = success_stream();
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
    .expect("run fake Claude");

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
        [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence"
        ]
    );
    assert!(output.outcome.is_ok());
    assert_eq!(output.stdout, stream.as_bytes());
    assert_eq!(output.stderr.as_slice(), b"");
    assert!(output.usage.is_none());
}

#[test]
fn permission_denial_is_fatal_even_with_nonzero_exit_and_malformed_tail() {
    let temporary = TempDir::new().expect("temporary project");
    let executable = temporary.path().join("fake-claude");
    let raw = format!(
        "{}\n{{broken\n",
        r#"{"type":"system","subtype":"permission_denied","tool_name":"Bash"}"#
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
    assert!(failure.to_string().contains("Bash"));
    assert!(failure.to_string().contains("user's Claude configuration"));
    assert_eq!(run.stdout, raw.as_bytes());
    assert_eq!(run.stderr, b"failure");
}

#[test]
fn correction_continuation_fails_before_spawning() {
    let temporary = TempDir::new().expect("temporary project");
    let executable = temporary.path().join("fake-claude");
    let marker = temporary.path().join("spawned");
    write_executable(
        &executable,
        &format!("#!/bin/sh\nprintf spawned > {}\n", marker.display()),
    );
    let profile = profile_with_executable(&executable);
    let error = ClaudeBackend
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
        .expect("Claude cannot resume typed correction");
    assert!(error.to_string().contains("Claude backend"));
    assert!(!marker.exists());
}

fn profile_with_executable(executable: &Path) -> Profile {
    let document = format!(
        "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'claude'\nexecutable = {:?}\n",
        executable.to_string_lossy()
    );
    toml::from_str(&document).expect("deserialize Claude test profile")
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).expect("write fake Claude executable");
    let mut permissions = fs::metadata(path)
        .expect("read fake executable metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).expect("mark fake executable");
}

#[test]
fn arguments_inherit_stage_model_and_thinking() {
    let agent = AgentConfig {
        stages: AgentStages {
            implementation: AgentStageConfig {
                model: Some("stage-model".to_owned()),
                thinking: Some(ThinkingLevel::Max),
                ..AgentStageConfig::default()
            },
            ..AgentStages::default()
        },
        ..AgentConfig::default()
    };
    assert_eq!(
        arguments(&agent, PromptRole::Implementation).expect("stage argv"),
        [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--model",
            "stage-model",
            "--effort",
            "max"
        ]
    );
}

#[test]
fn successful_run_with_reported_denial_is_fatal() {
    let temporary = TempDir::new().expect("temporary project");
    let executable = temporary.path().join("fake-claude");
    let stream = format!(
        "{}\n",
        r#"{"type":"result","subtype":"success","is_error":false,"result":"complete","permission_denials":[{"tool_name":"Bash"},{"tool_name":"Edit"}]}"#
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
    .expect("collect Claude response");
    let failure = run
        .outcome
        .expect_err("successful result still has a denial");
    assert_eq!(failure.kind(), BackendFailureKind::Fatal);
    assert!(failure.to_string().contains("2 permission denial"));
    assert!(failure.to_string().contains("Bash, Edit"));
}

#[test]
fn timeout_and_cancellation_keep_their_classification_with_denial_output() {
    let temporary = TempDir::new().expect("temporary project");
    let executable = temporary.path().join("fake-claude");
    let marker = temporary.path().join("started");
    let denial = r#"{"type":"system","subtype":"permission_denied","tool_name":"Bash"}"#;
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
    .expect("collect timed Claude process");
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
        .expect("join cancelled Claude invocation")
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
fn invalid_utf8_after_a_valid_denial_preserves_the_denial() {
    let mut stream = format!(
        "{}\n",
        r#"{"type":"system","subtype":"permission_denied","tool_name":"Bash"}"#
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
    let executable = temporary.path().join("fake-claude");
    let stream = success_stream();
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
    .expect("collect nonzero Claude process");
    let failure = run
        .outcome
        .expect_err("nonzero exit beats successful-looking output");
    assert_eq!(failure.kind(), BackendFailureKind::Retryable);
    assert!(
        failure
            .to_string()
            .contains("Claude exited with exit status: 7")
    );
    assert_eq!(run.stdout, stream.as_bytes());
    assert_eq!(run.stderr, b"failure");
}

#[test]
fn successful_stream_with_incomplete_prompt_delivery_is_retryable() {
    let temporary = TempDir::new().expect("temporary project");
    let executable = temporary.path().join("fake-claude");
    let stream = success_stream();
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
    .expect("collect incomplete Claude process");
    let failure = run
        .outcome
        .expect_err("prompt must be delivered completely");
    assert_eq!(failure.kind(), BackendFailureKind::Retryable);
    assert!(failure.to_string().contains("closed stdin"));
}
