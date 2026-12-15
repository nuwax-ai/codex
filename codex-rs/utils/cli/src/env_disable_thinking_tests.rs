//! `NUWAX_DISABLE_THINKING` (alias `CODEX_DISABLE_THINKING`) as the CLI seed
//! reads it (2026-12-14, `my-docs/disable-thinking-plan-2026-12-14.md` §3.1).

use super::*;
use pretty_assertions::assert_eq;

fn off(raw: Option<&str>) -> (Option<OsString>, &'static str) {
    seed_env(raw, NUWAX_DISABLE_THINKING_ENV)
}

fn no_effort() -> (Option<OsString>, &'static str) {
    seed_env(None, MODEL_REASONING_EFFORT_ENV)
}

fn json(raw: &str) -> Option<codex_model_provider_info::ThinkingConfig> {
    Some(codex_model_provider_info::parse_thinking_config(raw).expect("valid object"))
}

fn pinned() -> Vec<(String, Value)> {
    vec![
        (FORCE_OFF_CONFIG_KEY.to_string(), Value::Boolean(true)),
        (
            "model_reasoning_effort".to_string(),
            Value::String("none".into()),
        ),
    ]
}

/// Every truthy word, in any case, seeds the lock and the off word — with no
/// JSON object and no effort variable. The seed used to depend on the object
/// being present.
#[test]
fn disable_thinking_seeds_the_lock_and_the_off_word() {
    for raw in ["1", "true", "YES", " on ", "True"] {
        let mut overrides = vec![];
        apply_env_effort_override(&mut overrides, no_effort(), None, off(Some(raw)))
            .expect("truthy");
        assert_eq!(overrides, pinned(), "{raw:?}");
    }
}

/// `false` is not a statement, and neither is an unset or blank variable.
#[test]
fn disable_thinking_false_or_blank_seeds_nothing() {
    for raw in ["0", "false", "No", " off ", "   "] {
        let mut overrides = vec![];
        apply_env_effort_override(&mut overrides, no_effort(), None, off(Some(raw)))
            .expect("off is not a statement");
        assert!(overrides.is_empty(), "{raw:?}");
    }
    let mut overrides = vec![];
    apply_env_effort_override(&mut overrides, no_effort(), None, off(None)).expect("unset");
    assert!(overrides.is_empty());
}

/// A misspelling must fail naming the variable: reading it as "off" would
/// leave thinking on with no clue why.
#[test]
fn disable_thinking_rejects_other_values_by_name() {
    let mut overrides = vec![];
    let error = apply_env_effort_override(&mut overrides, no_effort(), None, off(Some("treu")))
        .expect_err("treu is not on/off");
    assert!(error.contains("NUWAX_DISABLE_THINKING"), "{error}");
    assert!(
        error.contains("treu") && error.contains("true/1/yes/on"),
        "{error}"
    );
    assert!(overrides.is_empty());
    // The CODEX_ spelling is named when it is the one that was set.
    let error = apply_env_effort_override(
        &mut vec![],
        no_effort(),
        None,
        seed_env(Some("treu"), DISABLE_THINKING_ENV),
    )
    .expect_err("treu is not on/off");
    assert!(error.contains("CODEX_DISABLE_THINKING"), "{error}");
}

/// An explicit `-c model_reasoning_effort=...` wins over the switch
/// completely, the lock included, and its value is not even validated.
#[test]
fn disable_thinking_yields_to_an_explicit_override() {
    for raw in ["1", "treu"] {
        let expected = vec![(
            "model_reasoning_effort".to_string(),
            Value::String("high".into()),
        )];
        let mut overrides = expected.clone();
        apply_env_effort_override(&mut overrides, no_effort(), None, off(Some(raw)))
            .expect("explicit wins");
        assert_eq!(overrides, expected);
    }
}

#[test]
fn disable_thinking_is_idempotent_with_the_other_sources() {
    let mut overrides = vec![];
    apply_env_effort_override(
        &mut overrides,
        no_effort(),
        json(r#"{"force_off":true}"#),
        off(Some("1")),
    )
    .expect("one setting");
    assert_eq!(overrides, pinned());
    // A legacy effort equal to none agrees too.
    let mut overrides = vec![];
    apply_env_effort_override(
        &mut overrides,
        seed_env(Some("none"), MODEL_REASONING_EFFORT_ENV),
        None,
        off(Some("1")),
    )
    .expect("none agrees");
    assert_eq!(overrides, pinned());
}

/// `false` is not a statement: it neither pins nor cancels the object's pin.
#[test]
fn disable_thinking_false_does_not_cancel_a_json_force_off() {
    let mut overrides = vec![];
    apply_env_effort_override(
        &mut overrides,
        no_effort(),
        json(r#"{"force_off":true}"#),
        off(Some("false")),
    )
    .expect("the object still pins");
    assert_eq!(overrides, pinned());
}

/// Each conflict names both sources. These are the rows of the shared
/// contract the ACP adapter loads from `tests/thinking_merge_cases.json`.
#[test]
fn disable_thinking_conflicts_name_both_sources() {
    // The effort variable is named by the spelling that was actually set.
    for effort_env in [NUWAX_MODEL_REASONING_EFFORT_ENV, MODEL_REASONING_EFFORT_ENV] {
        let error = apply_env_effort_override(
            &mut vec![],
            seed_env(Some("high"), effort_env),
            None,
            off(Some("1")),
        )
        .expect_err("a positive effort against the switch");
        assert!(
            error.contains(effort_env) && error.contains("NUWAX_DISABLE_THINKING"),
            "{error}"
        );
    }

    let error = apply_env_effort_override(
        &mut vec![],
        no_effort(),
        json(r#"{"force_off":false}"#),
        off(Some("1")),
    )
    .expect_err("an explicit false contradicts the switch");
    assert!(
        error.contains("NUWAX_DISABLE_THINKING")
            && error.contains("NUWAX_THINKING_CONFIG.force_off = false"),
        "{error}"
    );

    let error = apply_env_effort_override(
        &mut vec![],
        no_effort(),
        json(r#"{"default_effort":"high"}"#),
        off(Some("1")),
    )
    .expect_err("a positive default against the switch");
    assert!(
        error.contains("NUWAX_DISABLE_THINKING")
            && error.contains("NUWAX_THINKING_CONFIG.default_effort"),
        "{error}"
    );

    let error = apply_env_effort_override(
        &mut vec![],
        no_effort(),
        json(r#"{"reasoning_can_disable":false,"reasoning_effort_levels":["low"]}"#),
        off(Some("1")),
    )
    .expect_err("the deployment cannot be turned off");
    assert!(
        error.contains("NUWAX_DISABLE_THINKING")
            && error.contains("NUWAX_THINKING_CONFIG.reasoning_can_disable"),
        "{error}"
    );
}

/// The switch reaches the engine through the one entry every launcher uses
/// (`parse_overrides`), so run that in a child process: the environment is
/// process-wide and the other tests here must not see it.
#[cfg(any(unix, windows))]
#[test]
fn disable_thinking_reaches_every_entry_point() {
    let exe = std::env::current_exe().expect("test binary");
    // (NUWAX switch, CODEX switch, thinking config JSON, whether it parses)
    type Case<'a> = (Option<&'a str>, Option<&'a str>, Option<&'a str>, bool);
    let cases: [Case; 7] = [
        (Some("1"), None, None, true),
        (None, Some("true"), None, true),
        (Some("on"), Some("on"), None, true),
        (Some("1"), None, Some(r#"{"force_off":true}"#), true),
        // The same intent spelled two ways is a split-brain configuration.
        (Some("1"), Some("true"), None, false),
        // An explicit false in the object contradicts the switch.
        (Some("1"), None, Some(r#"{"force_off":false}"#), false),
        // A misspelling fails at startup.
        (Some("treu"), None, None, false),
    ];
    for (nuwax, codex, json, ok) in cases {
        let mut command = std::process::Command::new(&exe);
        command
            .args([
                "--exact",
                "config_override::env_disable_thinking_tests::parse_disable_thinking_child",
                "--ignored",
            ])
            .env_remove(NUWAX_DISABLE_THINKING_ENV)
            .env_remove(DISABLE_THINKING_ENV)
            .env_remove(codex_model_provider_info::THINKING_CONFIG_ENV)
            .env_remove(NUWAX_MODEL_REASONING_EFFORT_ENV)
            .env_remove(MODEL_REASONING_EFFORT_ENV)
            .env("CODEX_TEST_DISABLE_EXPECT", if ok { "ok" } else { "err" });
        if let Some(nuwax) = nuwax {
            command.env(NUWAX_DISABLE_THINKING_ENV, nuwax);
        }
        if let Some(codex) = codex {
            command.env(DISABLE_THINKING_ENV, codex);
        }
        if let Some(json) = json {
            command.env(codex_model_provider_info::THINKING_CONFIG_ENV, json);
        }
        let output = command.output().expect("run parser in isolated process");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "parser child failed or matched no tests: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(any(unix, windows))]
#[test]
#[ignore = "subprocess entry point for disable_thinking_reaches_every_entry_point"]
fn parse_disable_thinking_child() {
    let pinned = std::env::var("CODEX_TEST_DISABLE_EXPECT").expect("test case") == "ok";
    let parsed = CliConfigOverrides {
        raw_overrides: vec![],
    }
    .parse_overrides();
    // Other seeds in the developer's environment may add entries, so assert
    // membership rather than the whole list.
    if pinned {
        let parsed = parsed.expect("the switch seeds");
        assert!(
            parsed.contains(&(FORCE_OFF_CONFIG_KEY.to_string(), Value::Boolean(true))),
            "{parsed:?}"
        );
        assert!(
            parsed.contains(&(
                "model_reasoning_effort".to_string(),
                Value::String("none".into())
            )),
            "{parsed:?}"
        );
    } else {
        let error = parsed.expect_err("must fail at startup");
        assert!(error.contains("DISABLE_THINKING"), "{error}");
    }
}
