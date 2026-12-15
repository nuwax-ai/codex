use super::*;
use pretty_assertions::assert_eq;

#[test]
fn env_effort_seeds_when_not_explicitly_overridden() {
    let mut overrides = vec![("model".to_string(), Value::String("x".into()))];
    apply_env_effort_override(
        &mut overrides,
        seed_env(Some(" NONE "), MODEL_REASONING_EFFORT_ENV),
        None,
        seed_env(None, NUWAX_DISABLE_THINKING_ENV),
    )
    .expect("valid");
    assert_eq!(
        overrides,
        vec![
            ("model".to_string(), Value::String("x".into())),
            (
                "model_reasoning_effort".to_string(),
                Value::String("none".into())
            ),
        ]
    );
}

#[test]
fn env_effort_yields_to_explicit_override() {
    let expected = vec![(
        "model_reasoning_effort".to_string(),
        Value::String("high".into()),
    )];
    for raw in ["none", "invalid"] {
        let mut overrides = expected.clone();
        apply_env_effort_override(
            &mut overrides,
            seed_env(Some(raw), MODEL_REASONING_EFFORT_ENV),
            None,
            seed_env(None, NUWAX_DISABLE_THINKING_ENV),
        )
        .expect("explicit wins");
        assert_eq!(overrides, expected);
    }
}

#[test]
fn env_effort_rejects_unknown_values_with_the_valid_list() {
    let mut overrides = vec![];
    let error = apply_env_effort_override(
        &mut overrides,
        seed_env(Some("hight"), MODEL_REASONING_EFFORT_ENV),
        None,
        seed_env(None, NUWAX_DISABLE_THINKING_ENV),
    )
    .expect_err("typo must fail fast");
    assert!(
        error.contains("hight") && error.contains("none/minimal"),
        "{error}"
    );
    assert!(overrides.is_empty());
}

#[test]
fn env_effort_ignores_unset_or_blank() {
    let mut overrides = vec![];
    apply_env_effort_override(
        &mut overrides,
        seed_env(None, MODEL_REASONING_EFFORT_ENV),
        None,
        seed_env(None, NUWAX_DISABLE_THINKING_ENV),
    )
    .expect("unset is a no-op");
    apply_env_effort_override(
        &mut overrides,
        seed_env(Some("   "), MODEL_REASONING_EFFORT_ENV),
        None,
        seed_env(None, NUWAX_DISABLE_THINKING_ENV),
    )
    .expect("blank is a no-op");
    assert!(overrides.is_empty());
}

#[cfg(any(unix, windows))]
#[test]
fn env_effort_rejects_non_unicode_unless_explicitly_overridden() {
    #[cfg(unix)]
    let raw = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![0xff])
    };
    #[cfg(windows)]
    let raw = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0xd800])
    };
    for explicit in ["", "low"] {
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "config_override::env_effort_tests::parse_non_unicode_effort_child",
                "--ignored",
            ])
            .env(MODEL_REASONING_EFFORT_ENV, &raw)
            .env("CODEX_TEST_EXPLICIT_EFFORT", explicit)
            .output()
            .expect("run parser in isolated process");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "parser child failed or matched no tests: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(any(unix, windows))]
#[test]
#[ignore = "subprocess entry point for env_effort_rejects_non_unicode_unless_explicitly_overridden"]
fn parse_non_unicode_effort_child() {
    let explicit = std::env::var("CODEX_TEST_EXPLICIT_EFFORT").expect("test case");
    let parsed = CliConfigOverrides {
        raw_overrides: if explicit.is_empty() {
            vec![]
        } else {
            vec![format!("model_reasoning_effort={explicit}")]
        },
    }
    .parse_overrides();
    let expected = if explicit.is_empty() {
        Err("Invalid CODEX_MODEL_REASONING_EFFORT: expected Unicode text".to_string())
    } else {
        Ok(vec![(
            "model_reasoning_effort".to_string(),
            Value::String(explicit),
        )])
    };
    assert_eq!(parsed, expected);
}

// ---- NUWAX_THINKING_CONFIG intent fields (2026-12-06) -----------------------

fn cfg(raw: &str) -> codex_model_provider_info::ThinkingConfig {
    codex_model_provider_info::parse_thinking_config(raw).expect("valid object")
}

#[test]
fn thinking_config_default_effort_seeds_when_the_variable_is_unset() {
    let mut overrides = vec![];
    apply_env_effort_override(
        &mut overrides,
        seed_env(None, MODEL_REASONING_EFFORT_ENV),
        Some(cfg(r#"{"default_effort":"high"}"#)),
        seed_env(None, NUWAX_DISABLE_THINKING_ENV),
    )
    .expect("seeds");
    assert_eq!(
        overrides,
        vec![(
            "model_reasoning_effort".to_string(),
            Value::String("high".into())
        )]
    );
}

#[test]
fn thinking_config_force_off_pins_the_off_and_seeds_the_runtime_lock() {
    let mut overrides = vec![];
    apply_env_effort_override(
        &mut overrides,
        seed_env(None, MODEL_REASONING_EFFORT_ENV),
        Some(cfg(r#"{"force_off":true}"#)),
        seed_env(None, NUWAX_DISABLE_THINKING_ENV),
    )
    .expect("the pin seeds");
    assert_eq!(
        overrides,
        vec![
            (
                "model_reasoning_force_off".to_string(),
                Value::Boolean(true)
            ),
            (
                "model_reasoning_effort".to_string(),
                Value::String("none".into())
            ),
        ]
    );
    // A conflicting legacy effort is a startup error naming both, not a silent win.
    let error = apply_env_effort_override(
        &mut vec![],
        seed_env(Some("high"), MODEL_REASONING_EFFORT_ENV),
        Some(cfg(r#"{"force_off":true}"#)),
        seed_env(None, NUWAX_DISABLE_THINKING_ENV),
    )
    .expect_err("conflict");
    assert!(error.contains("force_off = true"), "{error}");
    // Without the object, the variable alone still seeds its effort and no lock.
    let mut overrides = vec![];
    apply_env_effort_override(
        &mut overrides,
        seed_env(Some("high"), MODEL_REASONING_EFFORT_ENV),
        None,
        seed_env(None, NUWAX_DISABLE_THINKING_ENV),
    )
    .expect("variable alone");
    assert_eq!(
        overrides,
        vec![(
            "model_reasoning_effort".to_string(),
            Value::String("high".into())
        )]
    );
}

#[test]
fn thinking_config_default_effort_conflicts_with_a_different_variable() {
    let error = apply_env_effort_override(
        &mut vec![],
        seed_env(Some("high"), MODEL_REASONING_EFFORT_ENV),
        Some(cfg(r#"{"default_effort":"low"}"#)),
        seed_env(None, NUWAX_DISABLE_THINKING_ENV),
    )
    .expect_err("conflict");
    assert!(
        error.contains("CODEX_MODEL_REASONING_EFFORT")
            || error.contains("NUWAX_MODEL_REASONING_EFFORT"),
        "{error}"
    );
    assert!(
        error.contains("NUWAX_THINKING_CONFIG.default_effort"),
        "{error}"
    );
    apply_env_effort_override(
        &mut vec![],
        seed_env(Some("high"), MODEL_REASONING_EFFORT_ENV),
        Some(cfg(r#"{"default_effort":"high"}"#)),
        seed_env(None, NUWAX_DISABLE_THINKING_ENV),
    )
    .expect("idempotent");
}

#[test]
fn thinking_config_vendor_default_seeds_nothing_and_yields_to_explicit_c() {
    let mut overrides = vec![];
    apply_env_effort_override(
        &mut overrides,
        seed_env(None, MODEL_REASONING_EFFORT_ENV),
        Some(cfg(r#"{"default_effort":"vendor_default"}"#)),
        seed_env(None, NUWAX_DISABLE_THINKING_ENV),
    )
    .expect("no seed");
    assert!(overrides.is_empty());
    let mut overrides = vec![(
        "model_reasoning_effort".to_string(),
        Value::String("low".into()),
    )];
    apply_env_effort_override(
        &mut overrides,
        seed_env(None, MODEL_REASONING_EFFORT_ENV),
        Some(cfg(r#"{"force_off":true}"#)),
        seed_env(None, NUWAX_DISABLE_THINKING_ENV),
    )
    .expect("explicit wins");
    assert_eq!(overrides[0].1, Value::String("low".into()));
}

#[test]
fn thinking_config_vendor_default_yields_to_the_legacy_variable() {
    // `vendor_default` says "no deployment default"; it must not erase an
    // explicit legacy effort. (Both sides agree: ACP keeps the legacy value.)
    let mut overrides = vec![];
    apply_env_effort_override(
        &mut overrides,
        seed_env(Some("high"), MODEL_REASONING_EFFORT_ENV),
        Some(cfg(r#"{"default_effort":"vendor_default"}"#)),
        seed_env(None, NUWAX_DISABLE_THINKING_ENV),
    )
    .expect("legacy stands");
    assert_eq!(
        overrides,
        vec![(
            "model_reasoning_effort".to_string(),
            Value::String("high".into())
        )]
    );
}

/// The same cases the ACP adapter loads (`src/__tests__/fixtures/thinking-merge-cases.json`);
/// both copies of `utils/cli/tests/thinking_merge_cases.json` must stay identical.
#[test]
fn thinking_config_merge_agrees_with_the_shared_cases() {
    let raw = include_str!("../tests/thinking_merge_cases.json");
    let cases: Vec<serde_json::Value> = serde_json::from_str(raw).expect("fixture parses");
    assert!(cases.len() >= 5);
    for case in cases {
        let json = case["json"].as_str().expect("json");
        let legacy_effort = case["legacy"]["effort"].as_str();
        let config = codex_model_provider_info::parse_thinking_config(json).expect("valid object");
        // The adapter's `legacy.disableThinking` is the engine's
        // `NUWAX_DISABLE_THINKING`.
        let disable = case["legacy"]["disableThinking"].as_bool();
        let result = merge_effort_intent(
            legacy_effort.map(str::to_owned),
            "CODEX_MODEL_REASONING_EFFORT",
            Some(&config),
            disable,
            "NUWAX_DISABLE_THINKING",
        );
        if case["conflict"].as_bool() == Some(true) {
            let error = result.expect_err("the case must conflict on both sides");
            assert!(error.contains("conflicts with"), "{case}: {error}");
            continue;
        }
        let intent = result.expect("merges");
        let got = intent.effort.as_deref().map(str::to_ascii_lowercase);
        // `vendor_default` and unset both mean "no explicit tier".
        let expected = case["intent"]["default_effort"]
            .as_str()
            .filter(|e| *e != "vendor_default");
        assert_eq!(got.as_deref(), expected, "{case}");
        // An absent `force_off` in the intent means "not pinned".
        assert_eq!(
            intent.force_off,
            case["intent"]["force_off"].as_bool() == Some(true),
            "{case}"
        );
    }
}
