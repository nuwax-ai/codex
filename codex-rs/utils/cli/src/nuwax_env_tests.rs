//! Matrix tests for the NUWAX_* startup group: three-protocol shapes,
//! partial/invalid/non-Unicode values, precedence and credential handling.

use super::*;
use pretty_assertions::assert_eq;
use std::ffi::OsString;

fn input(
    model: Option<&str>,
    base_url: Option<&str>,
    wire_api: Option<&str>,
    api_key: Option<&str>,
) -> NuwaxEnvInput {
    let owned = |value: Option<&str>| value.map(|value| value.to_string().into());
    NuwaxEnvInput {
        model: owned(model),
        base_url: owned(base_url),
        wire_api: owned(wire_api),
        api_key: owned(api_key),
        ..Default::default()
    }
}

fn provider_seeds(wire_api: &str) -> Vec<(String, Value)> {
    vec![
        (
            "model_providers.nuwax_env".to_string(),
            Value::Table(
                toml::from_str::<toml::Table>(&format!(
                    "name = \"nuwax env provider\"\nbase_url = \"https://gw.example\"\n\
                     wire_api = \"{wire_api}\"\nenv_key = \"NUWAX_API_KEY\""
                ))
                .expect("provider table"),
            ),
        ),
        (
            "model_provider".to_string(),
            Value::String("nuwax_env".into()),
        ),
        ("model".to_string(), Value::String("m1".into())),
    ]
}

fn full_group_input() -> NuwaxEnvInput {
    input(
        Some("m1"),
        Some("https://gw.example"),
        Some("chat"),
        Some("k"),
    )
}

fn seed_provider_table(seeds: &[(String, Value)]) -> toml::Table {
    seeds
        .iter()
        .find(|(key, _)| key == "model_providers.nuwax_env")
        .and_then(|(_, value)| value.as_table())
        .expect("provider seed table")
        .clone()
}

#[cfg(unix)]
fn non_unicode() -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(vec![0xff, 0xfe])
}

#[test]
fn full_group_seeds_the_temporary_provider_for_each_wire() {
    for wire_api in ["responses", "chat", "anthropic"] {
        let seeds = nuwax_env_overrides(
            input(
                Some("m1"),
                Some("https://gw.example"),
                Some(wire_api),
                Some("secret-key"),
            ),
            /*cli_model*/ None,
            /*cli_provider*/ None,
            &[],
        )
        .expect("full group seeds");
        assert_eq!(seeds, provider_seeds(wire_api), "wire {wire_api}");
        // The credential is referenced, never embedded.
        let encoded = format!("{seeds:?}");
        assert!(
            !encoded.contains("secret-key"),
            "raw key must not appear: {encoded}"
        );
    }
}

#[test]
fn model_only_selects_an_existing_provider_model() {
    let seeds = nuwax_env_overrides(
        input(Some("glm-5.3"), None, None, None),
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &[],
    )
    .expect("model-only seeds");
    assert_eq!(
        seeds,
        vec![("model".to_string(), Value::String("glm-5.3".into()))]
    );
}

#[test]
fn inactive_group_with_no_variables_seeds_nothing() {
    let seeds = nuwax_env_overrides(
        input(None, None, None, None),
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &[],
    )
    .expect("no seeds");
    assert!(seeds.is_empty());
}

#[test]
fn partial_group_fails_fast_naming_the_missing_variables() {
    let error = nuwax_env_overrides(
        input(Some("m1"), Some("https://gw.example"), None, None),
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &[],
    )
    .expect_err("partial group must fail");
    assert!(
        error.contains("NUWAX_WIRE_API") && error.contains("NUWAX_API_KEY"),
        "error must name the missing variables: {error}"
    );
}

#[test]
fn group_without_any_model_fails_fast() {
    let error = nuwax_env_overrides(
        input(None, Some("https://gw.example"), Some("chat"), Some("k")),
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &[],
    )
    .expect_err("modelless group must fail");
    assert!(error.contains("requires a model"), "{error}");
}

#[test]
fn cli_model_satisfies_the_model_requirement_without_a_seed() {
    let seeds = nuwax_env_overrides(
        input(None, Some("https://gw.example"), Some("chat"), Some("k")),
        /*cli_model*/ Some("from-flag"),
        /*cli_provider*/ None,
        &[],
    )
    .expect("typed model satisfies the requirement");
    assert!(
        seeds.iter().all(|(key, _)| key != "model"),
        "the typed flag already provides the model; no seed needed: {seeds:?}"
    );
}

#[test]
fn explicit_cli_provider_selection_ignores_and_skips_validation_of_the_group() {
    // Even a partial, invalid group must not break a valid CLI config.
    let seeds = nuwax_env_overrides(
        input(Some("m1"), Some("not a url"), Some("bogus"), None),
        /*cli_model*/ None,
        /*cli_provider*/ Some("openai"),
        &[],
    )
    .expect("group is irrelevant under an explicit provider selection");
    assert!(seeds.is_empty());
}

#[test]
fn explicit_dash_c_provider_selection_behaves_like_the_typed_flag() {
    let existing = vec![(
        "model_provider".to_string(),
        Value::String("my-gateway".into()),
    )];
    let seeds = nuwax_env_overrides(
        input(
            Some("m1"),
            Some("https://gw.example"),
            Some("chat"),
            Some("k"),
        ),
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &existing,
    )
    .expect("explicit -c provider makes the group irrelevant");
    assert!(seeds.is_empty());
}

#[test]
fn explicit_dash_c_selecting_the_reserved_id_uses_the_full_group() {
    let existing = vec![(
        "model_provider".to_string(),
        Value::String("nuwax_env".into()),
    )];
    let seeds = nuwax_env_overrides(
        input(
            Some("m1"),
            Some("https://gw.example"),
            Some("anthropic"),
            Some("k"),
        ),
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &existing,
    )
    .expect("reserved-id selection uses the group");
    assert_eq!(
        seeds
            .iter()
            .map(|(key, _)| key.as_str())
            .collect::<Vec<_>>(),
        vec!["model_providers.nuwax_env", "model"]
    );
}

#[test]
fn invalid_values_are_rejected_with_field_names_only() {
    for (base_url, wire_api, api_key, expected) in [
        (
            Some("ftp://gw.example"),
            Some("chat"),
            Some("k"),
            "NUWAX_BASE_URL",
        ),
        (Some("https://"), Some("chat"), Some("k"), "NUWAX_BASE_URL"),
        (Some("  "), Some("chat"), Some("k"), "NUWAX_BASE_URL"),
        // Hostless authority that the old hand-rolled split accepted.
        (Some("http://@"), Some("chat"), Some("k"), "NUWAX_BASE_URL"),
        // Credentials in the userinfo never reach an endpoint.
        (
            Some("https://user:secret@gw.example"),
            Some("chat"),
            Some("k"),
            "NUWAX_BASE_URL",
        ),
        (
            Some("https://gw.example:notaport"),
            Some("chat"),
            Some("k"),
            "NUWAX_BASE_URL",
        ),
        (
            Some("https://gw.example"),
            Some("websocket"),
            Some("k"),
            "NUWAX_WIRE_API",
        ),
        (
            Some("https://gw.example"),
            Some("chat"),
            Some(" "),
            "NUWAX_API_KEY",
        ),
        (None, None, None, "NUWAX_MODEL"),
    ] {
        let error = nuwax_env_overrides(
            input(Some(" "), base_url, wire_api, api_key),
            /*cli_model*/ None,
            /*cli_provider*/ None,
            &[],
        )
        .expect_err("invalid values must fail the group");
        assert!(error.contains(expected), "expected {expected} in {error}");
        assert!(
            !error.contains("secret"),
            "errors never embed values: {error}"
        );
    }
}

#[test]
fn non_unicode_values_fail_with_variable_names() {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![0xff, 0xfe]);
        let error = nuwax_env_overrides(
            NuwaxEnvInput {
                model: None,
                base_url: Some(bad),
                wire_api: Some(OsString::from("chat")),
                api_key: Some(OsString::from("k")),
                ..Default::default()
            },
            /*cli_model*/ None,
            /*cli_provider*/ None,
            &[],
        )
        .expect_err("non-Unicode base URL must fail");
        assert!(error.contains("NUWAX_BASE_URL"), "{error}");
    }
}

#[test]
fn reserved_provider_id_conflict_is_a_hard_error() {
    for existing in [
        vec![(
            "model_providers.nuwax_env".into(),
            Value::Table(Default::default()),
        )],
        vec![(
            "model_providers.nuwax_env.env_key".into(),
            Value::String("OLD_KEY".into()),
        )],
        vec![(
            "model_providers.nuwax_env.base_url".into(),
            Value::String("https://old.example".into()),
        )],
        vec![(
            "model_providers".into(),
            Value::Table(
                [("nuwax_env".into(), Value::Table(Default::default()))]
                    .into_iter()
                    .collect(),
            ),
        )],
    ] {
        let error = nuwax_env_overrides(
            input(
                Some("m1"),
                Some("https://gw.example"),
                Some("chat"),
                Some("k"),
            ),
            /*cli_model*/ None,
            /*cli_provider*/ None,
            &existing,
        )
        .expect_err("reserved id collision must fail");
        assert!(error.contains("reserved"), "{error}");
    }
}

#[test]
fn explicit_dash_c_model_wins_over_the_environment_model() {
    let existing = vec![("model".to_string(), Value::String("from-c".into()))];
    let seeds = nuwax_env_overrides(
        input(
            Some("m1"),
            Some("https://gw.example"),
            Some("chat"),
            Some("k"),
        ),
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &existing,
    )
    .expect("explicit -c model must not be duplicated");
    assert!(
        seeds.iter().all(|(key, _)| key != "model"),
        "-c model wins; the environment must not add a competing seed: {seeds:?}"
    );
}

#[test]
fn replaced_blank_model_is_not_validated_for_active_or_inactive_group() {
    for active in [false, true] {
        for typed in [false, true] {
            let existing = if typed {
                vec![]
            } else {
                vec![("model".to_string(), Value::String("explicit".into()))]
            };
            let seeds = nuwax_env_overrides(
                input(
                    Some(" "),
                    active.then_some("https://gw.example"),
                    active.then_some("chat"),
                    active.then_some("k"),
                ),
                typed.then_some("explicit"),
                /*cli_provider*/ None,
                &existing,
            )
            .expect("unused model must not fail startup");
            assert!(seeds.iter().all(|(key, _)| key != "model"));
        }
    }
}

#[cfg(unix)]
#[test]
fn replaced_non_unicode_model_is_not_validated() {
    use std::os::unix::ffi::OsStringExt;

    let mut input = input(None, Some("https://gw.example"), Some("chat"), Some("k"));
    input.model = Some(OsString::from_vec(vec![0xff]));
    let seeds = nuwax_env_overrides(
        input,
        /*cli_model*/ Some("explicit"),
        /*cli_provider*/ None,
        &[],
    )
    .expect("explicit model replaces non-Unicode environment value");
    assert!(seeds.iter().all(|(key, _)| key != "model"));
}

#[test]
fn repeated_provider_overrides_adopt_only_the_final_selection() {
    for (first, last, expected_keys) in [
        (
            "other",
            "nuwax_env",
            vec!["model_providers.nuwax_env", "model"],
        ),
        ("nuwax_env", "other", vec![]),
    ] {
        let existing = vec![
            ("model_provider".into(), Value::String(first.into())),
            ("model_provider".into(), Value::String(last.into())),
        ];
        let seeds = nuwax_env_overrides(
            input(
                Some("m1"),
                Some("https://gw.example"),
                Some("chat"),
                Some("k"),
            ),
            /*cli_model*/ None,
            /*cli_provider*/ None,
            &existing,
        )
        .expect("last provider override determines environment adoption");
        assert_eq!(
            seeds
                .iter()
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>(),
            expected_keys
        );
    }
}

#[test]
fn optional_output_cap_is_a_numeric_seed_for_chat_and_anthropic() {
    for wire in ["chat", "anthropic", "responses"] {
        for cap in [1, 4096, i64::MAX] {
            let mut environment = input(
                Some("m1"),
                Some("https://gw.example"),
                Some(wire),
                Some("private-key"),
            );
            environment.max_output_tokens = Some(format!(" {cap} ").into());
            let actual = nuwax_env_overrides(
                environment,
                /*cli_model*/ None,
                /*cli_provider*/ None,
                &[],
            )
            .expect("supported output cap");
            let mut expected = provider_seeds(wire);
            expected[0]
                .1
                .as_table_mut()
                .expect("provider seed")
                .insert("max_output_tokens".into(), Value::Integer(cap));
            assert_eq!(actual, expected);
            assert!(
                !format!("{actual:?}").contains("private-key"),
                "credentials remain an environment reference"
            );
        }
    }
}

#[test]
fn adopted_output_cap_rejects_blank_nonpositive_nonnumeric_and_out_of_range_values() {
    for raw in [
        "",
        " ",
        "0",
        "-1",
        "1.5",
        "not-a-number",
        "9223372036854775808",
    ] {
        let mut environment = input(
            Some("m1"),
            Some("https://gw.example"),
            Some("chat"),
            Some("private-key"),
        );
        environment.max_output_tokens = Some(raw.into());
        let error = nuwax_env_overrides(
            environment,
            /*cli_model*/ None,
            /*cli_provider*/ None,
            &[],
        )
        .expect_err("invalid output cap must fail fast");
        assert!(error.contains("NUWAX_MAX_OUTPUT_TOKENS"), "{error}");
        assert!(
            !error.contains("private-key"),
            "errors never carry credentials"
        );
    }
}

#[cfg(unix)]
#[test]
fn adopted_output_cap_rejects_non_unicode() {
    use std::os::unix::ffi::OsStringExt;
    let mut environment = input(
        Some("m1"),
        Some("https://gw.example"),
        Some("anthropic"),
        Some("private-key"),
    );
    environment.max_output_tokens = Some(OsString::from_vec(vec![0xff]));
    let error = nuwax_env_overrides(
        environment,
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &[],
    )
    .expect_err("non-Unicode output cap");
    assert_eq!(
        error,
        "Invalid NUWAX_MAX_OUTPUT_TOKENS: expected Unicode text"
    );
}

#[test]
fn standalone_output_cap_no_longer_requires_the_group() {
    // Fork (2026-11-23): the cap seeds the global `model_max_output_tokens`
    // key (`config_override`), so it applies to whichever provider is
    // selected and must be valid on its own — this group no longer owns it.
    let environment = NuwaxEnvInput {
        max_output_tokens: Some("2048".into()),
        ..Default::default()
    };
    assert_eq!(
        nuwax_env_overrides(
            environment.clone(),
            /*cli_model*/ None,
            /*cli_provider*/ None,
            &[],
        )
        .expect("a standalone cap is valid now"),
        Vec::new()
    );
    assert_eq!(
        nuwax_env_overrides(
            environment.clone(),
            /*cli_model*/ None,
            /*cli_provider*/ Some("other-provider"),
            &[]
        )
        .expect("explicit provider wins"),
        Vec::new()
    );
    assert_eq!(
        nuwax_env_overrides(
            environment,
            /*cli_model*/ None,
            /*cli_provider*/ None,
            &[(
                "model_provider".into(),
                Value::String("other-provider".into())
            )]
        )
        .expect("explicit -c provider wins"),
        Vec::new()
    );

    // A partial *group* still fails, and the error names only group members:
    // the cap is not one of them any more.
    let partial = input(
        Some("m1"),
        Some("https://gw.example"),
        /*wire_api*/ None,
        Some("private-key"),
    );
    let error = nuwax_env_overrides(
        partial,
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &[],
    )
    .expect_err("partial group still fails");
    assert!(error.contains("NUWAX_WIRE_API"), "{error}");
    assert!(!error.contains("NUWAX_MAX_OUTPUT_TOKENS"), "{error}");

    let mut unused = input(
        Some("m1"),
        Some("invalid-url"),
        Some("responses"),
        Some("private-key"),
    );
    unused.max_output_tokens = Some("invalid-cap".into());
    assert_eq!(
        nuwax_env_overrides(
            unused,
            /*cli_model*/ None,
            /*cli_provider*/ Some("other-provider"),
            &[]
        )
        .expect("unused invalid options ignored"),
        Vec::new()
    );
}

#[test]
fn cli_cannot_supply_the_reserved_output_cap_field() {
    let mut environment = input(
        Some("m1"),
        Some("https://gw.example"),
        Some("chat"),
        Some("private-key"),
    );
    environment.max_output_tokens = Some("4096".into());
    let error = nuwax_env_overrides(
        environment,
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &[(
            "model_providers.nuwax_env.max_output_tokens".into(),
            Value::Integer(2048),
        )],
    )
    .expect_err("provider fields remain exclusive to the seed layer");
    assert!(error.contains("reserved"), "{error}");
}

#[test]
fn request_controls_seed_the_temporary_provider_table() {
    let input = full_group_input();
    let seeds = nuwax_env_overrides(
        NuwaxEnvInput {
            request_max_retries: Some("1".into()),
            stream_max_retries: Some("2".into()),
            stream_idle_timeout_ms: Some("120000".into()),
            ..input
        },
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &[],
    )
    .expect("valid controls");
    let provider = seed_provider_table(&seeds);
    assert_eq!(
        provider.get("request_max_retries"),
        Some(&toml::Value::Integer(1))
    );
    assert_eq!(
        provider.get("stream_max_retries"),
        Some(&toml::Value::Integer(2))
    );
    assert_eq!(
        provider.get("stream_idle_timeout_ms"),
        Some(&toml::Value::Integer(120_000))
    );

    // Zero retries is a legal, meaningful configuration (send exactly once).
    let zero = nuwax_env_overrides(
        NuwaxEnvInput {
            request_max_retries: Some("0".into()),
            ..full_group_input()
        },
        None,
        None,
        &[],
    )
    .expect("zero retries is legal");
    assert_eq!(
        seed_provider_table(&zero).get("request_max_retries"),
        Some(&toml::Value::Integer(0))
    );
}

#[test]
fn invalid_request_controls_fail_fast_naming_the_variable() {
    for (field, value, name) in [
        (1, "-1", "NUWAX_REQUEST_MAX_RETRIES"),
        (1, "not-a-number", "NUWAX_REQUEST_MAX_RETRIES"),
        (2, "-3", "NUWAX_STREAM_MAX_RETRIES"),
        (3, "0", "NUWAX_STREAM_IDLE_TIMEOUT_MS"),
        (3, "-100", "NUWAX_STREAM_IDLE_TIMEOUT_MS"),
        (3, "abc", "NUWAX_STREAM_IDLE_TIMEOUT_MS"),
    ] {
        let mut input = full_group_input();
        let os_value: std::ffi::OsString = value.into();
        match field {
            1 => input.request_max_retries = Some(os_value),
            2 => input.stream_max_retries = Some(os_value),
            _ => input.stream_idle_timeout_ms = Some(os_value),
        }
        let error = nuwax_env_overrides(input, None, None, &[])
            .expect_err("invalid control must fail the group");
        assert!(error.contains(name), "{value}: {error}");
        assert!(!error.contains(value) || value == "0", "{value}: {error}");
    }
}

#[cfg(unix)]
#[test]
fn non_unicode_request_control_names_the_variable() {
    let mut input = full_group_input();
    input.request_max_retries = Some(non_unicode());
    let error = nuwax_env_overrides(input, None, None, &[]).expect_err("non-unicode control");
    assert!(error.contains("NUWAX_REQUEST_MAX_RETRIES"), "{error}");
}

#[test]
fn orphaned_request_controls_require_the_complete_group() {
    let error = nuwax_env_overrides(
        NuwaxEnvInput {
            request_max_retries: Some("1".into()),
            stream_idle_timeout_ms: Some("1000".into()),
            ..Default::default()
        },
        None,
        None,
        &[],
    )
    .expect_err("orphaned controls fail fast");
    assert!(error.contains("NUWAX_REQUEST_MAX_RETRIES"), "{error}");
    assert!(error.contains("NUWAX_STREAM_IDLE_TIMEOUT_MS"), "{error}");
    assert!(error.contains("NUWAX_BASE_URL"), "{error}");
}

#[test]
fn bridge_selection_seeds_the_transport_override() {
    let responses_group = || {
        input(
            Some("m1"),
            Some("https://gw.example"),
            Some("responses"),
            Some("k"),
        )
    };
    for bridge in ["rig", "native"] {
        let seeds = nuwax_env_overrides(
            NuwaxEnvInput {
                bridge: Some(bridge.into()),
                ..responses_group()
            },
            /*cli_model*/ None,
            /*cli_provider*/ None,
            &[],
        )
        .expect("valid bridge selection");
        assert_eq!(
            seed_provider_table(&seeds).get("experimental_bridge"),
            Some(&toml::Value::String(bridge.into())),
            "{bridge}"
        );
    }

    // Unset must not seed the key: the fork default (rig for a third-party
    // Responses provider) has to stay reachable.
    let seeds = nuwax_env_overrides(
        responses_group(),
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &[],
    )
    .expect("default bridge");
    assert!(
        seed_provider_table(&seeds)
            .get("experimental_bridge")
            .is_none(),
        "unset NUWAX_BRIDGE must leave the fork default in place"
    );
}

#[test]
fn native_bridge_requires_the_responses_wire() {
    for wire_api in ["chat", "anthropic"] {
        let error = nuwax_env_overrides(
            NuwaxEnvInput {
                bridge: Some("native".into()),
                ..input(
                    Some("m1"),
                    Some("https://gw.example"),
                    Some(wire_api),
                    Some("k"),
                )
            },
            /*cli_model*/ None,
            /*cli_provider*/ None,
            &[],
        )
        .expect_err("native is a Responses-transport selection");
        assert!(
            error.contains("NUWAX_BRIDGE") && error.contains("NUWAX_WIRE_API"),
            "{wire_api}: {error}"
        );
    }
}

#[test]
fn invalid_or_orphaned_bridge_names_the_variable() {
    // `genai` named the legacy bridge until it was removed (2026-12-15); it is
    // refused like any other unknown value.
    for value in ["sidewinder", "genai", "   "] {
        let error = nuwax_env_overrides(
            NuwaxEnvInput {
                bridge: Some(value.into()),
                ..input(
                    Some("m1"),
                    Some("https://gw.example"),
                    Some("responses"),
                    Some("k"),
                )
            },
            /*cli_model*/ None,
            /*cli_provider*/ None,
            &[],
        )
        .expect_err("invalid bridge must fail the group");
        assert!(error.contains("NUWAX_BRIDGE"), "{value:?}: {error}");
    }

    let error = nuwax_env_overrides(
        NuwaxEnvInput {
            bridge: Some("native".into()),
            ..Default::default()
        },
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &[],
    )
    .expect_err("orphaned bridge fails fast");
    assert!(error.contains("NUWAX_BRIDGE"), "{error}");
    assert!(error.contains("NUWAX_BASE_URL"), "{error}");
}

#[cfg(unix)]
#[test]
fn non_unicode_bridge_names_the_variable() {
    let error = nuwax_env_overrides(
        NuwaxEnvInput {
            bridge: Some(non_unicode()),
            ..input(
                Some("m1"),
                Some("https://gw.example"),
                Some("responses"),
                Some("k"),
            )
        },
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &[],
    )
    .expect_err("non-unicode bridge must fail the group");
    assert!(error.contains("NUWAX_BRIDGE"), "{error}");
}

/// A `NuwaxEnvInput` carrying `levels` as `NUWAX_REASONING_EFFORT_LEVELS`.
fn with_levels(levels: &str) -> NuwaxEnvInput {
    NuwaxEnvInput {
        reasoning_effort_levels: Some(levels.to_string().into()),
        ..Default::default()
    }
}

fn kv(pairs: &[(&str, Value)]) -> Vec<(String, Value)> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

#[test]
fn the_full_group_seeds_the_declared_tiers_into_its_temporary_provider() {
    let seeds = nuwax_env_overrides(
        NuwaxEnvInput {
            reasoning_effort_levels: Some("low, high ,max".to_string().into()),
            ..full_group_input()
        },
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &[],
    )
    .expect("full group with tiers");
    let table = seed_provider_table(&seeds);
    assert_eq!(
        table.get("reasoning_effort_levels"),
        Some(&Value::Array(vec![
            Value::String("low".into()),
            Value::String("high".into()),
            Value::String("max".into()),
        ])),
        "the tiers ride the temporary provider, normalized"
    );
}

#[test]
fn the_declared_tiers_seed_onto_the_provider_dash_c_selected() {
    let existing = kv(&[("model_provider", Value::String("glm".into()))]);
    let seeds = nuwax_env_overrides(
        with_levels("low,high,max"),
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &existing,
    )
    .expect("tiers seed onto the selected provider");
    assert_eq!(
        seeds,
        kv(&[(
            "model_providers.glm.reasoning_effort_levels",
            Value::Array(vec![
                Value::String("low".into()),
                Value::String("high".into()),
                Value::String("max".into()),
            ])
        )])
    );
}

#[test]
fn an_explicit_dash_c_list_wins_over_the_env_tiers() {
    let existing = kv(&[
        ("model_provider", Value::String("glm".into())),
        (
            "model_providers.glm.reasoning_effort_levels",
            Value::Array(vec![Value::String("high".into())]),
        ),
    ]);
    let seeds = nuwax_env_overrides(
        with_levels("low,high,max"),
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &existing,
    )
    .expect("an explicit list is not overridden");
    assert!(
        seeds.is_empty(),
        "the -c list already says what to use: {seeds:?}"
    );
}

/// The silent drop this guards against: a provider chosen by `config.toml` is
/// not visible to this layer, so the tiers cannot be attached — and attaching
/// nothing would leave the operator believing they are checked.
#[test]
fn the_declared_tiers_without_a_selectable_provider_fail_naming_the_variable() {
    let error = nuwax_env_overrides(
        with_levels("low,high,max"),
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &[],
    )
    .expect_err("tiers with no provider must not be dropped");
    assert!(
        error.contains("NUWAX_REASONING_EFFORT_LEVELS")
            && error.contains("model_provider")
            && error.contains("config.toml"),
        "the message must name the variable and both ways to attach it: {error}"
    );
}

#[test]
fn the_declared_tiers_with_a_typed_provider_selection_fail_rather_than_drop() {
    let error = nuwax_env_overrides(
        with_levels("low,high,max"),
        /*cli_model*/ None,
        /*cli_provider*/ Some("ollama"),
        &[],
    )
    .expect_err("tiers cannot attach to a typed provider selection");
    assert!(
        error.contains("NUWAX_REASONING_EFFORT_LEVELS") && error.contains("config.toml"),
        "the message must name the variable and where to set it: {error}"
    );
}

/// Which words *are* tiers is rig's to answer, not this layer's to copy: the
/// value is passed through and the bridge refuses a word rig does not spell
/// before a request is built. Asserted end to end in the bridge's own suite
/// (`reasoning_effort` and the `wire` tests); here it only has to survive.
#[test]
fn a_tier_word_is_passed_through_for_rig_to_judge() {
    let existing = kv(&[("model_provider", Value::String("glm".into()))]);
    let seeds = nuwax_env_overrides(
        with_levels("low,ultra-high"),
        /*cli_model*/ None,
        /*cli_provider*/ None,
        &existing,
    )
    .expect("the shape is this layer's only concern");
    assert_eq!(
        seeds,
        kv(&[(
            "model_providers.glm.reasoning_effort_levels",
            Value::Array(vec![
                Value::String("low".into()),
                Value::String("ultra-high".into()),
            ])
        )])
    );
}

#[test]
fn an_empty_tier_list_is_refused_rather_than_meaning_no_tiers() {
    for value in ["", "   ", ",", " , ,"] {
        let error = nuwax_env_overrides(
            with_levels(value),
            /*cli_model*/ None,
            /*cli_provider*/ Some("ollama"),
            &[],
        )
        .expect_err("an empty list must fail the variable");
        assert!(
            error.contains("NUWAX_REASONING_EFFORT_LEVELS"),
            "{value:?} must be refused naming the variable: {error}"
        );
    }
}

// ---------------------------------------------------------------------------
// NUWAX_THINKING_OFF_STYLE (fork 2026-12-04): how an explicit off is spelled
// ---------------------------------------------------------------------------

fn with_style(mut input: NuwaxEnvInput, raw: &str) -> NuwaxEnvInput {
    input.thinking_off_style = Some(raw.to_string().into());
    input
}

fn provider_field<'a>(
    seeds: &'a [(String, Value)],
    provider: &str,
    field: &str,
) -> Option<&'a Value> {
    seeds
        .iter()
        .find(|(key, _)| key == &format!("model_providers.{provider}"))
        .and_then(|(_, value)| value.get(field))
}

#[test]
fn thinking_off_style_seeds_the_temporary_provider_in_the_full_group() {
    let seeds = nuwax_env_overrides(
        with_style(full_group_input(), r#"{"m1":"chat_template_kwargs"}"#),
        None,
        None,
        &[],
    )
    .expect("seeds");
    let map = provider_field(&seeds, "nuwax_env", "thinking_off").expect("seeded");
    assert_eq!(
        map.get("m1").and_then(Value::as_str),
        Some("chat_template_kwargs")
    );
    // An explicit -c map on the same key wins over the environment. The
    // group is inactive here (no base URL), so only the model seed and the
    // style lookup run; the explicit key suppresses the seed.
    let existing = vec![(
        "model_providers.nuwax_env.thinking_off".to_string(),
        toml::Value::Table(toml::Table::from_iter([(
            "m1".to_string(),
            toml::Value::String("thinking_type".into()),
        )])),
    )];
    let mut existing = existing;
    existing.push(("model_provider".to_string(), Value::String("my-gw".into())));
    existing.push((
        "model_providers.my-gw.thinking_off".to_string(),
        toml::Value::Table(toml::Table::from_iter([(
            "m1".to_string(),
            toml::Value::String("thinking_type".into()),
        )])),
    ));
    let seeds = nuwax_env_overrides(
        with_style(
            input(Some("m1"), None, None, None),
            r#"{"m1":"chat_template_kwargs"}"#,
        ),
        None,
        None,
        &existing,
    )
    .expect("seeds");
    assert!(
        !seeds
            .iter()
            .any(|(key, _)| key == "model_providers.my-gw.thinking_off"),
        "an explicit -c map wins: {seeds:?}"
    );
}

#[test]
fn thinking_off_style_attaches_to_an_explicit_c_provider_selection() {
    let existing = vec![("model_provider".to_string(), Value::String("my-gw".into()))];
    let seeds = nuwax_env_overrides(
        with_style(
            input(
                Some("m1"),
                Some("https://gw.example"),
                Some("chat"),
                Some("k"),
            ),
            r#"{"m1":"chat_template_kwargs"}"#,
        ),
        None,
        None,
        &existing,
    )
    .expect("seeds");
    let seeded = seeds
        .iter()
        .find(|(key, _)| key == "model_providers.my-gw.thinking_off")
        .map(|(_, value)| value.clone())
        .expect("attached to the selected provider");
    assert_eq!(
        seeded.get("m1").and_then(Value::as_str),
        Some("chat_template_kwargs")
    );
}

#[test]
fn thinking_off_style_refuses_built_in_providers_by_name() {
    let existing = vec![("model_provider".to_string(), Value::String("openai".into()))];
    let error = nuwax_env_overrides(
        with_style(
            input(
                Some("m1"),
                Some("https://gw.example"),
                Some("chat"),
                Some("k"),
            ),
            r#"{"m1":"chat_template_kwargs"}"#,
        ),
        None,
        None,
        &existing,
    )
    .expect_err("built-in providers rebuild from their own definition");
    assert!(
        error.contains("NUWAX_THINKING_OFF_STYLE") && error.contains("`openai`"),
        "{error}"
    );
}

#[test]
fn thinking_off_style_without_a_selected_provider_fails_fast() {
    // Group inactive (no base URL), tiers absent, and nothing selects a
    // provider: the value would never be read, so refuse it by name.
    let error = nuwax_env_overrides(
        with_style(
            input(Some("m1"), None, None, None),
            r#"{"m1":"chat_template_kwargs"}"#,
        ),
        None,
        None,
        &[],
    )
    .expect_err("no provider to attach to");
    assert!(error.contains("NUWAX_THINKING_OFF_STYLE"), "{error}");
}

#[test]
fn thinking_off_style_rejects_malformed_json_shapes() {
    for (raw, expected) in [
        ("not json", "not valid JSON"),
        (r#""chat_template_kwargs""#, "expected a JSON object"),
        ("{}", "at least one model"),
        (r#"{"":"chat_template_kwargs"}"#, "non-empty"),
        (
            r#"{" m1":"chat_template_kwargs"}"#,
            "surrounding whitespace",
        ),
        (r#"{"m1":42}"#, "must be a string"),
        // The engine's own mechanism vocabulary, validated here so a typo
        // names the variable (2026-12-05: `none` joined `chat_template_kwargs`).
        (r#"{"m1":"   "}"#, "unknown thinking-off mechanism"),
        (
            r#"{"m1":"enable_thinking"}"#,
            "unknown thinking-off mechanism `enable_thinking`",
        ),
        (
            r#"{"m1":"off"}"#,
            "expected `chat_template_kwargs` or `none`",
        ),
        ("   ", "blank"),
    ] {
        let error = nuwax_env_overrides(with_style(full_group_input(), raw), None, None, &[])
            .expect_err("malformed value must fail fast");
        assert!(
            error.contains("NUWAX_THINKING_OFF_STYLE") && error.contains(expected),
            "{raw:?}: {error}"
        );
    }
}

#[test]
fn thinking_off_style_accepts_the_none_mechanism() {
    // `none` is the operator's statement that this deployment takes the OpenAI
    // spelling `reasoning_effort:"none"`; it is seeded verbatim, not rewritten.
    let seeds = nuwax_env_overrides(
        with_style(full_group_input(), r#"{"m1":"none"}"#),
        None,
        None,
        &[],
    )
    .expect("a valid map seeds");
    // The seeds are (config key, value) pairs; find the provider payload and
    // read the map back rather than matching escaped JSON text.
    let (_, value) = seeds
        .iter()
        .find(|(key, _)| key == "model_providers.nuwax_env")
        .expect("the temporary provider is seeded");
    let map = value
        .get("thinking_off")
        .and_then(|v| v.as_table())
        .expect("thinking_off is a table");
    assert_eq!(
        map.get("m1").and_then(|v| v.as_str()),
        Some("none"),
        "the word is seeded verbatim"
    );
}

#[test]
fn thinking_off_style_is_ignored_with_an_explicit_cli_provider() {
    let seeds = nuwax_env_overrides(
        with_style(full_group_input(), r#"{"m1":"chat_template_kwargs"}"#),
        None,
        Some("my-gw"),
        &[],
    )
    .expect_err("an explicit typed provider selection cannot be attached to");
    assert!(seeds.contains("NUWAX_THINKING_OFF_STYLE"), "{seeds}");
}

// ---- NUWAX_THINKING_CONFIG (2026-12-06) --------------------------------

fn with_config(mut input: NuwaxEnvInput, raw: &str) -> NuwaxEnvInput {
    input.thinking_config = Some(raw.to_string().into());
    input
}

#[test]
fn thinking_config_seeds_the_temporary_provider_in_the_full_group() {
    let seeds = nuwax_env_overrides(
        with_config(
            full_group_input(),
            r#"{"default_effort":"none","reasoning_effort_levels":["low","high"],
                "thinking_off":{"m1":"chat_template_kwargs"}}"#,
        ),
        None,
        None,
        &[],
    )
    .expect("a valid object seeds");
    let table = seed_provider_table(&seeds);
    assert_eq!(
        table.get("reasoning_effort_levels"),
        Some(&Value::Array(vec![
            Value::String("low".into()),
            Value::String("high".into())
        ]))
    );
    assert_eq!(
        table.get("thinking_off"),
        Some(&toml::Value::try_from(serde_json::json!({"m1": "chat_template_kwargs"})).unwrap())
    );
    // Intent fields ride the session, never the provider.
    assert!(table.get("default_effort").is_none());
    assert!(table.get("force_off").is_none());
}

#[test]
fn thinking_inline_from_the_json_seeds_the_temporary_provider() {
    // The engine's reader accepts `thinking_inline` (2026-12-14), so the CLI
    // seeds it like every other provider field. The full group is the Chat
    // wire, where `true` is legal.
    let seeds = nuwax_env_overrides(
        with_config(full_group_input(), r#"{"thinking_inline":true}"#),
        None,
        None,
        &[],
    )
    .expect("a valid object seeds");
    let table = seed_provider_table(&seeds);
    assert_eq!(table.get("thinking_inline"), Some(&Value::Boolean(true)));
}

#[test]
fn thinking_config_attaches_to_an_explicit_c_provider_selection() {
    // A config.toml-defined custom provider, selected with -c. The env group
    // itself is not set: the object describes that provider.
    let existing: Vec<(String, Value)> = vec![
        ("model_provider".to_string(), Value::String("my-gw".into())),
        (
            "model_providers.my-gw".to_string(),
            toml::from_str::<toml::Table>(
                "name = \"g\"\nbase_url = \"https://gw.example/anthropic\"\nwire_api = \"anthropic\"\n",
            )
            .unwrap()
            .into(),
        ),
    ];
    let seeds = nuwax_env_overrides(
        with_config(
            NuwaxEnvInput::default(),
            r#"{"default_effort":"high","thinking_effort_style":"adaptive"}"#,
        ),
        None,
        None,
        &existing,
    )
    .expect("attaches");
    assert_eq!(
        seeds,
        vec![(
            "model_providers.my-gw.thinking_effort_style".to_string(),
            Value::String("adaptive".into())
        )]
    );
}

#[test]
fn thinking_config_without_a_selected_provider_fails_fast() {
    let error = nuwax_env_overrides(
        with_config(
            NuwaxEnvInput::default(),
            r#"{"reasoning_effort_levels":["low"]}"#,
        ),
        None,
        None,
        &[],
    )
    .expect_err("no provider to attach to");
    assert!(
        error.contains("NUWAX_THINKING_CONFIG") && error.contains("model_provider"),
        "{error}"
    );
    // Intent-only objects need no provider.
    nuwax_env_overrides(
        with_config(NuwaxEnvInput::default(), r#"{"default_effort":"none"}"#),
        None,
        None,
        &[],
    )
    .expect("intent fields ride the session");
}

#[test]
fn thinking_config_refuses_built_in_providers_by_name() {
    let error = nuwax_env_overrides(
        with_config(
            NuwaxEnvInput::default(),
            r#"{"reasoning_effort_levels":["low"]}"#,
        ),
        None,
        None,
        &[("model_provider".to_string(), Value::String("openai".into()))],
    )
    .expect_err("built-in providers drop the fields");
    assert!(
        error.contains("NUWAX_THINKING_CONFIG") && error.contains("`openai`"),
        "{error}"
    );
}

#[test]
fn thinking_config_malformed_json_names_the_variable_and_path() {
    let error = nuwax_env_overrides(
        with_config(full_group_input(), r#"{"thinking_off":{"m":"off"}}"#),
        None,
        None,
        &[],
    )
    .expect_err("bad mechanism");
    assert!(
        error.contains("NUWAX_THINKING_CONFIG.thinking_off[\"m\"]") && error.contains("expected"),
        "{error}"
    );
}

#[test]
fn thinking_config_and_the_single_purpose_variables_merge_per_field() {
    // Same tier list in both spellings: one setting, seeded once.
    let mut input = with_config(
        full_group_input(),
        r#"{"reasoning_effort_levels":["low","high"]}"#,
    );
    input.reasoning_effort_levels = Some("low,high".into());
    let seeds = nuwax_env_overrides(input, None, None, &[]).expect("idempotent");
    let table = seed_provider_table(&seeds);
    assert_eq!(
        table
            .get("reasoning_effort_levels")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );

    // Different lists: both sources named.
    let mut input = with_config(full_group_input(), r#"{"reasoning_effort_levels":["low"]}"#);
    input.reasoning_effort_levels = Some("low,high".into());
    let error = nuwax_env_overrides(input, None, None, &[]).expect_err("conflict");
    assert!(
        error.contains("NUWAX_REASONING_EFFORT_LEVELS")
            && error.contains("NUWAX_THINKING_CONFIG.reasoning_effort_levels"),
        "{error}"
    );

    // Different off maps: both named, old name included.
    let mut input = with_config(full_group_input(), r#"{"thinking_off":{"m1":"none"}}"#);
    input.thinking_off_style = Some(r#"{"m1":"chat_template_kwargs"}"#.into());
    let error = nuwax_env_overrides(input, None, None, &[]).expect_err("conflict");
    assert!(
        error.contains("NUWAX_THINKING_OFF_STYLE")
            && error.contains("NUWAX_THINKING_CONFIG.thinking_off"),
        "{error}"
    );

    // Only the variable names the field: the variable still seeds it.
    let mut input = full_group_input();
    input.reasoning_effort_levels = Some("low".into());
    let seeds = nuwax_env_overrides(
        with_config(input, r#"{"default_effort":"low"}"#),
        None,
        None,
        &[],
    )
    .expect("variable-only field");
    assert!(
        seed_provider_table(&seeds)
            .get("reasoning_effort_levels")
            .is_some()
    );
}

#[test]
fn thinking_config_cross_field_rules_apply_through_the_cli() {
    let error = nuwax_env_overrides(
        with_config(
            full_group_input(),
            r#"{"force_off":true,"default_effort":"high"}"#,
        ),
        None,
        None,
        &[],
    )
    .expect_err("conflict");
    assert!(
        error.contains(".default_effort") && error.contains("force_off"),
        "{error}"
    );
}

#[test]
fn thinking_config_provider_fields_on_the_wrong_wire_are_refused_at_startup() {
    // The temporary provider's wire is `chat` here; an Anthropic-only style
    // is caught by the provider-layer validation once the config is loaded —
    // and by the cross-check right here, naming the variable.
    let error = nuwax_env_overrides(
        with_config(
            full_group_input(),
            r#"{"thinking_effort_style":"adaptive"}"#,
        ),
        None,
        None,
        &[],
    )
    .expect_err("style on the chat wire");
    assert!(
        error.contains("NUWAX_THINKING_CONFIG") && error.contains("anthropic wire only"),
        "{error}"
    );
}

#[test]
fn thinking_config_on_the_attach_path_names_the_variable_for_a_wire_mismatch() {
    // A config.toml-shaped Chat provider selected with -c; the JSON carries an
    // Anthropic-only style. The provider-layer rule runs here and the error
    // names the variable, not just the field.
    let existing: Vec<(String, Value)> = vec![
        ("model_provider".to_string(), Value::String("my-gw".into())),
        (
            "model_providers.my-gw".to_string(),
            toml::from_str::<toml::Table>(
                "name = \"g\"\nbase_url = \"https://gw.example/v1\"\nwire_api = \"chat\"\n",
            )
            .unwrap()
            .into(),
        ),
    ];
    let error = nuwax_env_overrides(
        with_config(
            NuwaxEnvInput::default(),
            r#"{"thinking_effort_style":"adaptive"}"#,
        ),
        None,
        None,
        &existing,
    )
    .expect_err("wrong wire");
    assert!(
        error.contains("NUWAX_THINKING_CONFIG") && error.contains("anthropic wire only"),
        "{error}"
    );
}
