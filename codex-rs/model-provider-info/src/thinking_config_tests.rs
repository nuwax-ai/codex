use super::*;
use crate::{ChatBridge, WireApi};
use pretty_assertions::assert_eq;

fn qwen4() -> &'static str {
    r#"{"default_effort":"none","thinking_off":{"qwen4-35b-a3b":"chat_template_kwargs"}}"#
}

fn mimo_anthropic() -> &'static str {
    r#"{"default_effort":"high","thinking_effort_style":"adaptive"}"#
}

fn chat_provider() -> ModelProviderInfo {
    let mut info =
        ModelProviderInfo::create_openai_provider(Some("https://gw.example/v1".to_owned()));
    info.wire_api = WireApi::Chat;
    info
}

fn anthropic_provider() -> ModelProviderInfo {
    let mut info =
        ModelProviderInfo::create_openai_provider(Some("https://gw.example/anthropic".to_owned()));
    info.wire_api = WireApi::Anthropic;
    info
}

#[test]
fn an_empty_object_is_a_valid_empty_configuration() {
    let config = parse_thinking_config("{}").expect("empty object parses");
    assert!(config.is_empty());
    assert!(config.provider_overrides().is_empty());
}

#[test]
fn parses_both_documented_examples() {
    let config = parse_thinking_config(qwen4()).expect("qwen4 example");
    assert_eq!(config.default_effort.as_deref(), Some("none"));
    assert_eq!(config.force_off, None);
    assert_eq!(
        config
            .thinking_off
            .as_ref()
            .and_then(|m| m.get("qwen4-35b-a3b"))
            .map(String::as_str),
        Some("chat_template_kwargs")
    );
    let config = parse_thinking_config(mimo_anthropic()).expect("mimo example");
    assert_eq!(config.default_effort.as_deref(), Some("high"));
    assert_eq!(config.thinking_effort_style.as_deref(), Some("adaptive"));
}

#[test]
fn every_field_round_trips_into_provider_overrides() {
    let config = parse_thinking_config(
        r#"{"reasoning_effort_levels":["low","high"],"reasoning_can_disable":true,
            "thinking_off":{"m":"none"},"thinking_effort_style":"output_config","thinking_inline":false}"#,
    )
    .expect("parses");
    let overrides = config.provider_overrides();
    let names: Vec<&str> = overrides.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        names,
        vec![
            "reasoning_effort_levels",
            "reasoning_can_disable",
            "thinking_off",
            "thinking_effort_style",
            "thinking_inline"
        ]
    );
    assert_eq!(overrides[2].1, serde_json::json!({"m": "none"}));
    assert_eq!(overrides[4].1, serde_json::json!(false));
}

#[test]
fn refuses_malformed_input_naming_the_variable_and_path() {
    for (raw, path, detail) in [
        ("not json", "", "expected a JSON object"),
        ("[]", "", "expected a JSON object"),
        (
            r#"{"defalt_effort":"none"}"#,
            "",
            "unknown field `defalt_effort`",
        ),
        (
            r#"{"default_effort":null}"#,
            ".default_effort",
            "null is not a value",
        ),
        (
            r#"{"default_effort":"off"}"#,
            ".default_effort",
            "expected one of",
        ),
        (
            r#"{"default_effort":" none"}"#,
            ".default_effort",
            "expected one of",
        ),
        (r#"{"force_off":"yes"}"#, "", "invalid type"),
        (r#"{"thinking_inline":"yes"}"#, "", "invalid type"),
        (
            r#"{"thinking_inline":null}"#,
            ".thinking_inline",
            "null is not a value",
        ),
        (
            r#"{"reasoning_effort_levels":[]}"#,
            ".reasoning_effort_levels",
            "at least one tier",
        ),
        (
            r#"{"reasoning_effort_levels":["low","none"]}"#,
            ".reasoning_effort_levels[1]",
            "not an effort tier",
        ),
        (
            r#"{"reasoning_effort_levels":[" low"]}"#,
            ".reasoning_effort_levels[0]",
            "surrounding whitespace",
        ),
        (
            r#"{"thinking_off":{" m":"none"}}"#,
            ".thinking_off[\" m\"]",
            "surrounding whitespace",
        ),
        (
            r#"{"thinking_off":{"m":"off"}}"#,
            ".thinking_off[\"m\"]",
            "expected `chat_template_kwargs` or `none`",
        ),
        (
            r#"{"thinking_effort_style":"budget"}"#,
            ".thinking_effort_style",
            "expected `adaptive` or `output_config`",
        ),
    ] {
        let error = parse_thinking_config(raw).expect_err("must fail fast");
        assert!(
            error.contains("NUWAX_THINKING_CONFIG")
                && error.contains(path)
                && error.contains(detail),
            "{raw:?}: {error}"
        );
    }
}

#[test]
fn cross_field_conflicts_are_refused_with_both_paths() {
    for (raw, path, detail) in [
        // `false` contradicts every way of asking for off.
        (
            r#"{"reasoning_can_disable":false,"reasoning_effort_levels":["low"],"force_off":true}"#,
            ".force_off",
            "cannot be turned off",
        ),
        (
            r#"{"reasoning_can_disable":false,"reasoning_effort_levels":["low"],"default_effort":"none"}"#,
            ".default_effort",
            "cannot be turned off",
        ),
        (
            r#"{"reasoning_can_disable":false,"reasoning_effort_levels":["low"],"thinking_off":{"m":"none"}}"#,
            ".thinking_off",
            "cannot be turned off",
        ),
        // A positive default must be an allowed tier.
        (
            r#"{"default_effort":"high","reasoning_effort_levels":["low"]}"#,
            ".default_effort",
            "not in reasoning_effort_levels",
        ),
        // force_off pins the intent; a positive default contradicts it.
        (
            r#"{"force_off":true,"default_effort":"high"}"#,
            ".default_effort",
            "pinned to off",
        ),
    ] {
        let error = parse_thinking_config(raw).expect_err("must fail fast");
        assert!(
            error.contains("NUWAX_THINKING_CONFIG")
                && error.contains(path)
                && error.contains(detail),
            "{raw:?}: {error}"
        );
    }
    // These are consistent and must parse.
    for raw in [
        r#"{"force_off":true,"default_effort":"none"}"#,
        r#"{"force_off":true,"default_effort":"vendor_default"}"#,
        r#"{"force_off":true}"#,
        r#"{"reasoning_can_disable":false,"reasoning_effort_levels":["low","high"]}"#,
        // `false` stands alone (fork 2026-12-14): the off decision reads it on
        // every wire, tiers or not, so no tier list is needed beside it.
        r#"{"reasoning_can_disable":false}"#,
        r#"{"reasoning_can_disable":false,"thinking_off":{}}"#,
        r#"{"default_effort":"none","reasoning_effort_levels":["low"]}"#,
    ] {
        parse_thinking_config(raw).unwrap_or_else(|error| panic!("{raw:?}: {error}"));
    }
}

#[test]
fn validate_against_refuses_a_wire_mismatch_naming_the_variable() {
    // `thinking_off` is read by the Chat wire only; on Anthropic the provider
    // layer refuses it, and the variable's name is prepended so the operator
    // knows which setting to fix.
    let config = parse_thinking_config(qwen4()).expect("parses");
    let error = config
        .validate_against(&anthropic_provider())
        .expect_err("anthropic does not read thinking_off");
    assert!(
        error.contains("NUWAX_THINKING_CONFIG") && error.contains("thinking_off"),
        "{error}"
    );
    config
        .validate_against(&chat_provider())
        .expect("chat reads thinking_off");

    // And the other way round for the effort style.
    let config = parse_thinking_config(mimo_anthropic()).expect("parses");
    let error = config
        .validate_against(&chat_provider())
        .expect_err("chat does not read thinking_effort_style");
    assert!(
        error.contains("NUWAX_THINKING_CONFIG") && error.contains("anthropic wire only"),
        "{error}"
    );
    config
        .validate_against(&anthropic_provider())
        .expect("anthropic reads the style");
}

#[test]
fn thinking_inline_is_gated_to_the_rig_chat_wire_only_when_true() {
    // `true` asks the rig Chat wire to split; another wire or bridge cannot
    // honour it, so the provider layer refuses it here with the variable's
    // name. `false` only switches the automatic split off and is accepted
    // wherever it is written.
    let config = parse_thinking_config(r#"{"thinking_inline":true}"#).expect("parses");
    assert_eq!(config.thinking_inline, Some(true));
    config
        .validate_against(&chat_provider())
        .expect("rig chat reads thinking_inline");
    let error = config
        .validate_against(&anthropic_provider())
        .expect_err("anthropic does not read thinking_inline");
    assert!(
        error.contains("NUWAX_THINKING_CONFIG") && error.contains("chat wire only"),
        "{error}"
    );
    let mut native = chat_provider();
    native.experimental_bridge = Some(ChatBridge::Native);
    let error = config
        .validate_against(&native)
        .expect_err("the native transport does not implement the split");
    assert!(
        error.contains("NUWAX_THINKING_CONFIG") && error.contains("rig bridge only"),
        "{error}"
    );

    let config = parse_thinking_config(r#"{"thinking_inline":false}"#).expect("parses");
    assert_eq!(config.thinking_inline, Some(false));
    config
        .validate_against(&anthropic_provider())
        .expect("false is accepted on any wire");
}

#[test]
fn the_effort_words_match_the_cli_seed_vocabulary() {
    // The CLI's `model_reasoning_effort` seed accepts the same positive words;
    // `vendor_default` is this object's way to say "no explicit tier".
    for word in [
        "none",
        "minimal",
        "low",
        "medium",
        "high",
        "xhigh",
        "max",
        "ultra",
        "persistent",
    ] {
        let raw = format!(r#"{{"default_effort":"{word}"}}"#);
        parse_thinking_config(&raw).unwrap_or_else(|error| panic!("{word}: {error}"));
    }
}

#[test]
fn an_empty_thinking_off_map_is_a_deliberate_clear() {
    // Plan §2 acceptance: a higher layer's empty map clears a lower layer's map.
    let config = parse_thinking_config(r#"{"thinking_off":{}}"#).expect("an empty map is a clear");
    assert_eq!(config.thinking_off.as_ref().map(BTreeMap::len), Some(0));
    // It still conflicts with "cannot be turned off" only when non-empty — an empty
    // map names no mechanism, so the cross-field rule leaves it alone.
    parse_thinking_config(
        r#"{"reasoning_can_disable":false,"reasoning_effort_levels":["low"],"thinking_off":{}}"#,
    )
    .expect("an empty map is not a mechanism");
}

/// Fork fix (2026-12-14): `{}` in `thinking_off` clears the map and nothing
/// else. It used to return early, so every rule after it was skipped and a
/// contradictory object parsed where the ACP adapter refuses the same input.
#[test]
fn an_empty_thinking_off_map_no_longer_skips_the_cross_field_rules() {
    for (raw, path, detail) in [
        // force_off pins the intent; a positive default contradicts it.
        (
            r#"{"force_off":true,"default_effort":"high","thinking_off":{}}"#,
            ".default_effort",
            "pinned to off",
        ),
        // `false` contradicts every way of asking for off.
        (
            r#"{"reasoning_can_disable":false,"reasoning_effort_levels":["low"],"force_off":true,"thinking_off":{}}"#,
            ".force_off",
            "cannot be turned off",
        ),
        (
            r#"{"reasoning_can_disable":false,"reasoning_effort_levels":["low"],"default_effort":"none","thinking_off":{}}"#,
            ".default_effort",
            "cannot be turned off",
        ),
        // A positive default must be an allowed tier.
        (
            r#"{"default_effort":"high","reasoning_effort_levels":["low"],"thinking_off":{}}"#,
            ".default_effort",
            "not in reasoning_effort_levels",
        ),
        // The style is validated too.
        (
            r#"{"thinking_off":{},"thinking_effort_style":"budget"}"#,
            ".thinking_effort_style",
            "expected `adaptive` or `output_config`",
        ),
    ] {
        let error = parse_thinking_config(raw).expect_err("must fail fast");
        assert!(
            error.contains("NUWAX_THINKING_CONFIG")
                && error.contains(path)
                && error.contains(detail),
            "{raw:?}: {error}"
        );
    }
}

/// `force_off` keeps "unsaid" apart from an explicit `false` (2026-12-14): the
/// CLI seed merges the object with `NUWAX_DISABLE_THINKING`, and the two only
/// contradict when the object really said `false`.
#[test]
fn force_off_keeps_unsaid_apart_from_an_explicit_false() {
    assert_eq!(
        parse_thinking_config("{}").expect("empty object").force_off,
        None
    );
    assert_eq!(
        parse_thinking_config(r#"{"force_off":false}"#)
            .expect("explicit false")
            .force_off,
        Some(false)
    );
    assert_eq!(
        parse_thinking_config(r#"{"force_off":true}"#)
            .expect("true")
            .force_off,
        Some(true)
    );
    // An explicit `false` contradicts nothing on its own.
    parse_thinking_config(r#"{"force_off":false,"default_effort":"high"}"#)
        .expect("no pin, so any default is fine");
}
