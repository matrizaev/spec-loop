use std::fs;
use std::path::Path;

use tempfile::TempDir;

use super::{AgentBackendKind, AgentStage, Profile};

#[test]
fn every_prompt_collection_is_enumerated_and_validated() {
    for role in [
        "plan_author",
        "plan_review",
        "plan_audit",
        "plan_review_clarification",
        "implementation",
        "review",
        "review_audit",
        "review_clarification",
    ] {
        let profile: Profile = toml::from_str(&format!(
            "schema_version=3\n[specs]\nactive_globs=['specs/*.md']\nid_regex='(?P<id>.*)'\n[agent]\nbackend='pi'\n[prompts]\n{role}=['{role}.md']\n"
        )).expect("profile");
        assert_eq!(
            profile.prompts.files().collect::<Vec<_>>(),
            [&std::path::PathBuf::from(format!("{role}.md"))]
        );
        profile.validate().expect("relative prompt path");
        for invalid in ["", "/absolute.md", "bad\0path"] {
            let text = serde_json::to_string(invalid).expect("quote invalid path");
            let profile: Profile = toml::from_str(&format!(
                "schema_version=3\n[specs]\nactive_globs=['specs/*.md']\nid_regex='(?P<id>.*)'\n[agent]\nbackend='pi'\n[prompts]\n{role}=[{text}]\n"
            )).expect("invalid-path profile");
            assert!(
                profile
                    .validate()
                    .expect_err("invalid prompt path")
                    .to_string()
                    .contains("profile resource path must be a non-empty repository-relative path")
            );
        }
    }
}

#[test]
fn profile_load_reports_manual_migration_for_legacy_versions() {
    for version in [1, 2] {
        let temporary = TempDir::new().expect("create temporary profile directory");
        let path = temporary.path().join("profile.toml");
        fs::write(&path, format!("schema_version = {version}\n")).expect("write legacy profile");

        let error = Profile::load(&path).expect_err("legacy profile must be rejected");
        let message = error.to_string();
        assert!(message.contains(&format!("profile schema v{version}")));
        assert!(message.contains("migrate manually to schema_version = 3"));
        assert!(message.contains("no automatic migration is available"));
        assert!(message.contains("agent.backend = \"pi\""));
        assert!(message.contains("built-in backend requires agent.model"));
    }
}

#[test]
fn documented_profiles_parse_and_validate() {
    for example in [
        include_str!("../../examples/profiles/basic.toml"),
        include_str!("../../examples/profiles/builtin-call-limit.toml"),
        include_str!("../../examples/profiles/planned-archive.toml"),
        include_str!("../../examples/profiles/status-update.toml"),
        include_str!("../../examples/profiles/claude.toml"),
        include_str!("../../examples/profiles/codex.toml"),
        include_str!("../../.spec-loop.toml"),
    ] {
        let profile: Profile = toml::from_str(example).expect("valid example TOML");
        assert!(profile.validate().is_ok());
    }

    let status_update: Profile =
        toml::from_str(include_str!("../../examples/profiles/status-update.toml"))
            .expect("valid status-update profile");
    assert!(status_update.validate().is_ok());
    assert_eq!(
        status_update.archive.destination.as_deref(),
        Some("specs/implemented")
    );
    let finish_action = status_update
        .actions
        .on_finish
        .first()
        .expect("status-update finish action");
    assert_eq!(
        finish_action.argv,
        [
            "sed",
            "-i",
            r"s/^\*\*Status:\*\* Active$/**Status:** Complete/",
            "{spec_path}"
        ]
    );
}

#[test]
fn builtin_backend_omits_call_limit_and_requires_explicit_model() {
    let missing_model: Profile = toml::from_str(
        "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n",
    )
    .expect("parse profile with omitted backend");
    assert_eq!(missing_model.agent.backend, AgentBackendKind::Builtin);
    let error = missing_model
        .validate()
        .expect_err("built-in backend requires explicit model");
    assert!(error.to_string().contains("agent.model is required"));

    let configured: Profile = toml::from_str(
            "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nmodel = 'model-name'\n",
        )
        .expect("parse built-in profile");
    configured.validate().expect("valid built-in profile");
    assert_eq!(configured.agent.max_tool_calls, None);
    assert_eq!(configured.agent.max_tool_output_bytes(), 1_048_576);

    let explicitly_limited: Profile = toml::from_str(
        "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nmodel = 'model-name'\nmax_tool_calls = 3\n",
    )
    .expect("parse explicit call limit");
    explicitly_limited
        .validate()
        .expect("positive explicit call limit is valid");
    assert_eq!(explicitly_limited.agent.max_tool_calls, Some(3));
}

#[test]
fn context_compaction_defaults_off_and_is_builtin_only() {
    let omitted: Profile = toml::from_str(
        "schema_version=3\n[specs]\nactive_globs=['specs/*.md']\nid_regex='(?P<id>.*)'\n[agent]\nbackend='builtin'\nmodel='fixture-model'\n",
    )
    .expect("parse profile with omitted compaction option");
    assert!(!omitted.agent.context_compaction);
    omitted
        .validate()
        .expect("legacy built-in profile remains valid");

    let enabled: Profile = toml::from_str(
        "schema_version=3\n[specs]\nactive_globs=['specs/*.md']\nid_regex='(?P<id>.*)'\n[agent]\nbackend='builtin'\nmodel='fixture-model'\ncontext_compaction=true\n",
    )
    .expect("parse opt-in profile");
    enabled
        .validate()
        .expect("built-in compaction opt-in is valid");
    assert!(enabled.agent.context_compaction);

    let pi_default: Profile = toml::from_str(
        "schema_version=3\n[specs]\nactive_globs=['specs/*.md']\nid_regex='(?P<id>.*)'\n[agent]\nbackend='pi'\ncontext_compaction=false\n",
    )
    .expect("parse explicit disabled Pi option");
    assert!(!pi_default.agent.context_compaction);
    pi_default
        .validate()
        .expect("disabled option leaves Pi valid");

    let pi: Profile = toml::from_str(
        "schema_version=3\n[specs]\nactive_globs=['specs/*.md']\nid_regex='(?P<id>.*)'\n[agent]\nbackend='pi'\ncontext_compaction=true\n",
    )
    .expect("parse Pi compaction option");
    assert!(
        pi.validate()
            .expect_err("Pi cannot opt into built-in compaction")
            .to_string()
            .contains("agent.context_compaction is only valid for the built-in backend")
    );
}

#[test]
fn validates_backend_specific_tool_limits() {
    for (field, value) in [("max_tool_calls", 0), ("max_tool_output_bytes", 0)] {
        let profile: Profile = toml::from_str(&format!(
                "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nmodel = 'model-name'\n{field} = {value}\n"
            ))
            .expect("parse zero builtin limit");
        let error = profile
            .validate()
            .expect_err("zero built-in limits must be rejected");
        assert!(error.to_string().contains("must be positive when set"));

        let pi_profile: Profile = toml::from_str(&format!(
                "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'pi'\n{field} = 1\n"
            ))
            .expect("parse Pi builtin-only limit");
        let error = pi_profile
            .validate()
            .expect_err("Pi rejects built-in-only tool limits");
        assert!(
            error
                .to_string()
                .contains("only valid for the built-in backend")
        );
    }
}

#[test]
fn rejects_unknown_agent_call_limit_field() {
    let profile = "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nmodel = 'model-name'\nmax_tool_callz = 1\n";
    assert!(toml::from_str::<Profile>(profile).is_err());
}

#[test]
fn reasoning_effort_maps_thinking_levels_and_respects_stage_override() {
    let profile: Profile = toml::from_str(
            "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nmodel = 'model-name'\nthinking = 'off'\n[agent.stages.implementation]\nmodel = 'stage-model'\nthinking = 'xhigh'\n",
        )
        .expect("parse reasoning profile");
    let agent = &profile.agent;
    assert_eq!(
        agent
            .thinking_for(AgentStage::Planning)
            .map(|thinking| thinking.provider_values().1),
        Some("none")
    );
    assert_eq!(
        agent
            .thinking_for(AgentStage::Implementation)
            .map(|thinking| thinking.provider_values().1),
        Some("xhigh")
    );
    assert_eq!(agent.model_for(AgentStage::Review), Some("model-name"));
    assert_eq!(
        agent.model_for(AgentStage::Implementation),
        Some("stage-model")
    );
    for (input, expected) in [
        ("minimal", "minimal"),
        ("low", "low"),
        ("medium", "medium"),
        ("high", "high"),
        ("max", "max"),
    ] {
        let profile: Profile = toml::from_str(&format!(
                "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nmodel = 'model-name'\nthinking = {input:?}\n"
            ))
            .expect("parse thinking profile");
        assert_eq!(
            profile
                .agent
                .thinking_for(AgentStage::Review)
                .map(|thinking| thinking.provider_values().1),
            Some(expected)
        );
    }
}

#[test]
fn rejects_pi_resource_overrides_in_profile() {
    for (name, value) in [
        ("trust_project", "false"),
        ("allow_mcp", "false"),
        ("extensions", "[]"),
        ("skills", "[]"),
        ("writer_tools", "['read']"),
    ] {
        let profile = format!(
            "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'pi'\n{name} = {value}\n"
        );
        assert!(
            toml::from_str::<Profile>(&profile).is_err(),
            "agent.{name} unexpectedly accepted"
        );
    }
}

#[test]
fn rejects_unknown_profile_fields() {
    let result = toml::from_str::<Profile>(
        "schema_version = 3\nunknown = true\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'pi'\n",
    );
    assert!(result.is_err());
}

#[test]
fn validates_pi_thinking_levels_for_global_and_stage_settings() {
    for level in ["off", "minimal", "low", "medium", "high", "xhigh", "max"] {
        let profile: Profile = toml::from_str(&format!(
                "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'pi'\nthinking = {level:?}\n"
            ))
            .expect("parse supported thinking level");
        assert!(profile.validate().is_ok(), "thinking level {level:?}");
    }

    for section in [
        "[agent]",
        "[agent.stages.planning]",
        "[agent.stages.implementation]",
        "[agent.stages.review]",
    ] {
        let agent = if section == "[agent]" {
            format!("{section}\nbackend = 'pi'\nthinking = 'unsupported'\n")
        } else {
            format!("[agent]\nbackend = 'pi'\n{section}\nthinking = 'unsupported'\n")
        };
        let profile = format!(
            "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n{agent}"
        );
        assert!(
            toml::from_str::<Profile>(&profile).is_err(),
            "unsupported thinking level in {section} must fail deserialization"
        );
    }
}

#[test]
fn rejects_unmatched_closing_brace_before_placeholder() {
    for value in ["}{spec_id}", "prefix}{spec_id}"] {
        let profile: Profile = toml::from_str(&format!(
                "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'pi'\n[[actions.on_finish]]\nname = 'placeholder test'\nargv = ['printf', {value:?}]\n"
            ))
            .expect("parse malformed placeholder profile");
        assert!(
            profile
                .validate()
                .is_err_and(|error| error.to_string().contains("unmatched closing brace"))
        );
    }
}

#[test]
fn check_argv_keeps_non_template_braces_as_literal_data() {
    let profile: Profile = toml::from_str(
            "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'pi'\n[[checks]]\nname = 'brace arguments'\nargv = ['grep', '-E', '^[0-9]{3}$', '{unknown', '}']\n",
        )
        .expect("parse check with literal braces");
    profile
        .validate()
        .expect("literal check argv braces are not templates");
}

#[test]
fn minimal_profile_defaults_review_context_and_empty_actions() {
    let profile: Profile = toml::from_str(
            "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'pi'\n",
        )
        .expect("parse minimal profile");
    profile.validate().expect("validate minimal profile");
    assert_eq!(profile.plan.max_passes, 0);
    assert_eq!(profile.implementation.max_passes, 0);
    assert_eq!(profile.review.context.argv, ["git", "diff"]);
    assert!(profile.actions.on_finish.is_empty());
}

#[test]
fn split_pass_limits_parse_validate_and_reject_completion() {
    let valid: Profile = toml::from_str(
        "schema_version=3\n[specs]\nactive_globs=['specs/*.md']\nid_regex='(?P<id>.*)'\n[plan]\nmax_passes=3\n[implementation]\nmax_passes=4\n",
    )
    .expect("parse split pass limits");
    assert_eq!(valid.plan.max_passes, 3);
    assert_eq!(valid.implementation.max_passes, 4);

    for (section, value, field) in [
        ("plan", "-1", "plan.max_passes"),
        ("plan", "'2'", "plan.max_passes"),
        ("implementation", "-1", "implementation.max_passes"),
        ("implementation", "'2'", "implementation.max_passes"),
    ] {
        let profile = format!(
            "schema_version=3\n[specs]\nactive_globs=['specs/*.md']\nid_regex='(?P<id>.*)'\n[{section}]\nmax_passes={value}\n"
        );
        let temporary = TempDir::new().expect("create invalid profile directory");
        let path = temporary.path().join("profile.toml");
        fs::write(&path, profile).expect("write invalid pass limit profile");
        let error = Profile::load(&path).expect_err("invalid pass limit should fail");
        assert!(error.to_string().contains(field), "{error}");
    }

    let unknown = toml::from_str::<Profile>(
        "schema_version=3\n[specs]\nactive_globs=['specs/*.md']\nid_regex='(?P<id>.*)'\n[implementation]\nmax_pasess=2\n",
    )
    .expect_err("unknown implementation key should fail");
    assert!(unknown.to_string().contains("max_pasess"), "{unknown}");
}

#[test]
fn profile_load_rejects_completion_table_with_migration_message() {
    for table in ["[completion]\nmax_passes = 0\n", "[completion]\n"] {
        let temporary = TempDir::new().expect("create profile directory");
        let path = temporary.path().join("profile.toml");
        fs::write(
            &path,
            format!(
                "schema_version=3\n[specs]\nactive_globs=['specs/*.md']\nid_regex='(?P<id>.*)'\n{table}"
            ),
        )
        .expect("write obsolete profile");

        let error = Profile::load(&path).expect_err("completion table must be rejected");
        let message = error.to_string();
        assert!(message.contains(&path.display().to_string()), "{message}");
        assert!(
            message.contains("completion.max_passes was replaced"),
            "{message}"
        );
        assert!(
            message.contains("plan.max_passes (plan roles)"),
            "{message}"
        );
        assert!(
            message.contains("implementation.max_passes (implementation and review roles)"),
            "{message}"
        );
        assert!(
            message.contains("Remove [completion] and set the new fields."),
            "{message}"
        );
    }
}

#[test]
fn context_window_limits_must_be_positive_and_builtin_only() {
    for (section, field, expected) in [
        ("", "context_window_tokens", "agent.context_window_tokens"),
        (
            "[agent.stages.planning]\n",
            "context_window_tokens",
            "agent.stages.planning.context_window_tokens",
        ),
        (
            "[agent.stages.implementation]\n",
            "context_window_tokens",
            "agent.stages.implementation.context_window_tokens",
        ),
        (
            "[agent.stages.review]\n",
            "context_window_tokens",
            "agent.stages.review.context_window_tokens",
        ),
    ] {
        let profile: Profile = toml::from_str(&format!(
            "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nmodel = 'model-name'\n{section}{field} = 0\n"
        ))
        .expect("parse zero context limit");
        let error = profile
            .validate()
            .expect_err("zero context limit must fail");
        assert!(error.to_string().contains(expected));
        assert!(error.to_string().contains("must be positive"));

        let pi_profile: Profile = toml::from_str(&format!(
            "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'pi'\n{section}{field} = 100\n"
        ))
        .expect("parse Pi context limit");
        let error = pi_profile
            .validate()
            .expect_err("Pi must reject context limits");
        assert!(error.to_string().contains(expected));
        assert!(
            error
                .to_string()
                .contains("only valid for the built-in backend")
        );
    }
}

#[test]
fn context_window_limit_follows_stage_model_inheritance() {
    let inherited: Profile = toml::from_str(
        "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nmodel = 'global-model'\ncontext_window_tokens = 1000\n",
    )
    .expect("parse inherited-model limits");
    inherited.validate().expect("valid inherited-model limits");
    for stage in [
        AgentStage::Planning,
        AgentStage::Implementation,
        AgentStage::Review,
    ] {
        assert_eq!(inherited.agent.context_window_tokens_for(stage), Some(1000));
    }

    let stage_limit: Profile = toml::from_str(
        "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nmodel = 'global-model'\ncontext_window_tokens = 1000\n[agent.stages.review]\ncontext_window_tokens = 750\n",
    )
    .expect("parse stage limit");
    stage_limit.validate().expect("valid stage limit");
    assert_eq!(
        stage_limit
            .agent
            .context_window_tokens_for(AgentStage::Review),
        Some(750)
    );

    let overridden_model: Profile = toml::from_str(
        "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nmodel = 'global-model'\ncontext_window_tokens = 1000\n[agent.stages.implementation]\nmodel = 'stage-model'\n",
    )
    .expect("parse stage model override");
    overridden_model
        .validate()
        .expect("valid stage model override");
    assert_eq!(
        overridden_model
            .agent
            .context_window_tokens_for(AgentStage::Implementation),
        None
    );

    let override_with_limit: Profile = toml::from_str(
        "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nmodel = 'global-model'\ncontext_window_tokens = 1000\n[agent.stages.planning]\nmodel = 'stage-model'\ncontext_window_tokens = 500\n",
    )
    .expect("parse overridden model with explicit stage limit");
    override_with_limit
        .validate()
        .expect("valid overridden model limit");
    assert_eq!(
        override_with_limit
            .agent
            .context_window_tokens_for(AgentStage::Planning),
        Some(500)
    );

    let no_limit: Profile = toml::from_str(
        "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nmodel = 'global-model'\n",
    )
    .expect("parse absent context limit");
    no_limit.validate().expect("valid absent limit");
    assert_eq!(
        no_limit.agent.context_window_tokens_for(AgentStage::Review),
        None
    );
}

#[test]
fn schema_v3_backend_defaults_map_to_harness_executables() {
    for (backend, executable) in [
        ("builtin", None),
        ("pi", Some("pi")),
        ("claude", Some("claude")),
        ("codex", Some("codex")),
    ] {
        let model = if backend == "builtin" {
            "model = 'fixture-model'\n"
        } else {
            ""
        };
        let profile: Profile = toml::from_str(&format!(
            "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = '{backend}'\n{model}"
        ))
        .expect("parse backend profile");
        assert_eq!(profile.schema_version, 3);
        profile.validate().expect("validate backend profile");
        assert_eq!(
            profile
                .agent
                .executable_path()
                .map(|path| path.to_string_lossy().into_owned()),
            executable.map(str::to_owned),
            "default executable for {backend}"
        );
    }
}

#[test]
fn claude_and_codex_reject_all_builtin_only_resource_fields() {
    let fields = [
        ("context_window_tokens", "7"),
        ("context_compaction", "true"),
        ("max_tool_calls", "7"),
        ("max_tool_output_bytes", "7"),
    ];
    for backend in ["claude", "codex"] {
        let disabled_compaction: Profile = toml::from_str(&format!(
            "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = '{backend}'\ncontext_compaction = false\n"
        ))
        .expect("parse disabled built-in option");
        disabled_compaction
            .validate()
            .expect("explicit false compaction remains valid for subprocess backends");
        for (field, value) in fields {
            let profile: Profile = toml::from_str(&format!(
                "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = '{backend}'\n{field} = {value}\n"
            ))
            .expect("parse global backend-only setting");
            let error = profile.validate().expect_err("built-in-only setting");
            assert!(
                error
                    .to_string()
                    .contains("only valid for the built-in backend"),
                "{backend} {field}: {error}"
            );
        }
        for stage in ["planning", "implementation", "review"] {
            let profile: Profile = toml::from_str(&format!(
                "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = '{backend}'\n[agent.stages.{stage}]\ncontext_window_tokens = 7\n"
            ))
            .expect("parse per-stage context limit");
            let error = profile.validate().expect_err("stage context limit");
            assert!(
                error
                    .to_string()
                    .contains("only valid for the built-in backend")
            );
        }
    }
}

#[test]
fn thinking_mappings_are_backend_specific_and_rejected_at_profile_load_validation() {
    for (backend, levels) in [
        (
            "claude",
            [
                ("off", None),
                ("minimal", None),
                ("low", Some("low")),
                ("medium", Some("medium")),
                ("high", Some("high")),
                ("xhigh", Some("xhigh")),
                ("max", Some("max")),
            ],
        ),
        (
            "codex",
            [
                ("off", Some("none")),
                ("minimal", Some("minimal")),
                ("low", Some("low")),
                ("medium", Some("medium")),
                ("high", Some("high")),
                ("xhigh", Some("xhigh")),
                ("max", Some("max")),
            ],
        ),
    ] {
        for (level, expected) in levels {
            let profile: Profile = toml::from_str(&format!(
                "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = '{backend}'\nthinking = '{level}'\n"
            ))
            .expect("parse thinking selection");
            let validation = profile.validate();
            if let Some(expected) = expected {
                validation.expect("validate supported thinking");
                assert_eq!(
                    profile
                        .agent
                        .thinking
                        .and_then(|thinking| thinking.value_for_backend(profile.agent.backend)),
                    Some(expected),
                    "{backend} effort for {level}"
                );
            } else {
                let error = validation
                    .expect_err("reject unsupported thinking")
                    .to_string();
                assert!(error.contains(level), "{error}");
                assert!(error.to_lowercase().contains(backend), "{error}");
            }
        }
    }

    for (backend, level, field, stage_table) in [
        ("claude", "off", "agent.thinking", "[agent]"),
        (
            "claude",
            "minimal",
            "agent.stages.review.thinking",
            "[agent.stages.review]",
        ),
    ] {
        let document = if field == "agent.thinking" {
            format!(
                "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = '{backend}'\nthinking = '{level}'\n"
            )
        } else {
            format!(
                "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = '{backend}'\n{stage_table}\nthinking = '{level}'\n"
            )
        };
        let profile: Profile = toml::from_str(&document).expect("parse unsupported effort");
        let error = profile
            .validate()
            .expect_err("unsupported effort")
            .to_string();
        assert!(error.contains(field), "{error}");
        assert!(error.contains(level), "{error}");
        assert!(error.to_lowercase().contains(backend), "{error}");
    }
}

#[test]
fn explicit_subprocess_executable_overrides_backend_default() {
    for (backend, executable) in [
        ("pi", "tools/agent"),
        ("claude", "tools/claude"),
        ("codex", "tools/codex"),
    ] {
        let profile: Profile = toml::from_str(&format!(
            "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = '{backend}'\nexecutable = '{executable}'\n"
        ))
        .expect("parse explicit executable");
        profile.validate().expect("validate explicit executable");
        assert_eq!(
            profile.agent.executable_path().map(Path::to_path_buf),
            Some(Path::new(executable).to_path_buf())
        );
    }
}

#[test]
fn subprocess_extra_args_are_preserved_and_builtin_rejects_nonempty_args() {
    for backend in ["pi", "claude", "codex"] {
        let profile: Profile = toml::from_str(&format!(
            "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = '{backend}'\nextra_args = ['--config', 'approval_policy=\"never\"', '']\n"
        ))
        .expect("parse subprocess extra arguments");
        profile
            .validate()
            .expect("validate subprocess extra arguments");
        assert_eq!(
            profile.agent.extra_args,
            ["--config", "approval_policy=\"never\"", ""]
        );
    }

    let profile: Profile = toml::from_str(
        "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'builtin'\nmodel = 'fixture-model'\nextra_args = ['--unexpected']\n",
    )
    .expect("parse built-in profile with extra arguments");
    let error = profile
        .validate()
        .expect_err("reject extra arguments for built-in")
        .to_string();
    assert!(error.contains("agent.extra_args"));
    assert!(error.contains("subprocess"));
}

#[test]
fn extra_args_reject_nul_bytes() {
    let mut profile: Profile = toml::from_str(
        "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'codex'\nextra_args = ['valid']\n",
    )
    .expect("parse Codex profile");
    profile
        .agent
        .extra_args
        .push("invalid\0argument".to_owned());
    let error = profile
        .validate()
        .expect_err("reject NUL in extra argument")
        .to_string();
    assert!(error.contains("agent.extra_args"));
    assert!(error.contains("NUL"));
}

#[test]
fn explicit_builtin_executable_remains_ignored() {
    let profile: Profile = toml::from_str(
        "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'builtin'\nmodel = 'fixture-model'\nexecutable = '/missing/ignored-agent'\n",
    )
    .expect("parse built-in profile with legacy executable field");
    profile
        .validate()
        .expect("built-in ignores subprocess executable");
    assert_eq!(profile.agent.executable_path(), None);
}

#[test]
fn unsupported_claude_thinking_is_rejected_for_each_stage_field() {
    for (stage, field) in [
        ("planning", "agent.stages.planning.thinking"),
        ("implementation", "agent.stages.implementation.thinking"),
        ("review", "agent.stages.review.thinking"),
    ] {
        for level in ["off", "minimal"] {
            let profile: Profile = toml::from_str(&format!(
                "schema_version = 3\n[specs]\nactive_globs = ['specs/*.md']\nid_regex = '(?P<id>.*)'\n[agent]\nbackend = 'claude'\n[agent.stages.{stage}]\nthinking = '{level}'\n"
            ))
            .expect("parse unsupported stage thinking");
            let error = profile
                .validate()
                .expect_err("unsupported Claude stage level")
                .to_string();
            assert!(error.contains(field), "{error}");
            assert!(error.contains(level), "{error}");
            assert!(error.contains("Claude"), "{error}");
        }
    }
}
