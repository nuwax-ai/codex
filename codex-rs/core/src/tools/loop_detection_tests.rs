//! Tool-loop detector contract: thresholds, per-response dedupe, resets, fingerprints.

use super::*;
use codex_config::config_toml::LoopDetectionMode;

fn failing_response(detector: &mut ToolLoopDetector, fingerprint: &str) {
    detector.begin_response();
    detector.record_error(fingerprint);
}

#[test]
fn off_mode_neither_counts_nor_blocks() {
    let mut detector = ToolLoopDetector::new(LoopDetectionMode::Off);
    for _ in 0..10 {
        failing_response(&mut detector, "fp");
    }
    detector.begin_response();
    assert_eq!(detector.before_dispatch("fp"), DispatchAction::Allow);
    assert!(detector.entries.is_empty());
}

#[test]
fn observe_mode_counts_but_never_changes_behaviour() {
    let mut detector = ToolLoopDetector::new(LoopDetectionMode::Observe);
    for _ in 0..10 {
        failing_response(&mut detector, "fp");
    }
    detector.begin_response();
    assert_eq!(detector.before_dispatch("fp"), DispatchAction::Allow);
    // Still counted for logs.
    assert!(detector.entries.contains_key("fp"));
}

#[test]
fn enforce_nudges_on_the_third_attempt_and_blocks_the_fifth() {
    let mut detector = ToolLoopDetector::new(LoopDetectionMode::Enforce);

    // First attempt: nothing known yet.
    detector.begin_response();
    assert_eq!(detector.before_dispatch("fp"), DispatchAction::Allow);
    detector.record_error("fp");

    // Second attempt.
    detector.begin_response();
    assert_eq!(detector.before_dispatch("fp"), DispatchAction::Allow);
    detector.record_error("fp");

    // Third attempt is nudged.
    detector.begin_response();
    assert_eq!(detector.before_dispatch("fp"), DispatchAction::Nudge);
    detector.record_error("fp");

    // Fourth attempt still runs (nudge only).
    detector.begin_response();
    assert_eq!(detector.before_dispatch("fp"), DispatchAction::Nudge);
    detector.record_error("fp");

    // Fifth attempt is refused before it runs.
    detector.begin_response();
    assert_eq!(detector.before_dispatch("fp"), DispatchAction::Block);
}

#[test]
fn several_identical_calls_in_one_response_count_once() {
    let mut detector = ToolLoopDetector::new(LoopDetectionMode::Enforce);
    detector.begin_response();
    detector.record_error("fp");
    detector.record_error("fp");
    detector.record_error("fp");

    detector.begin_response();
    // One data point, so the second attempt is not yet a nudge.
    assert_eq!(detector.before_dispatch("fp"), DispatchAction::Allow);
}

#[test]
fn a_different_call_breaks_the_chain() {
    let mut detector = ToolLoopDetector::new(LoopDetectionMode::Enforce);
    for _ in 0..6 {
        failing_response(&mut detector, "fp-a");
    }
    failing_response(&mut detector, "fp-b");
    failing_response(&mut detector, "fp-a");

    detector.begin_response();
    // fp-a is consecutive once more: the intervening failure reset it.
    assert_eq!(detector.before_dispatch("fp-a"), DispatchAction::Allow);
}

#[test]
fn blocked_everything_requires_at_least_one_block_and_no_dispatch() {
    let mut detector = ToolLoopDetector::new(LoopDetectionMode::Enforce);
    assert!(!detector.blocked_everything());

    detector.begin_response();
    detector.blocked_this_response = 2;
    assert!(detector.blocked_everything());

    detector.dispatched_this_response = 1;
    assert!(!detector.blocked_everything());
}

#[test]
fn fingerprints_ignore_object_key_order_and_whitespace() {
    let a = fingerprint(
        "exec_command",
        &ToolPayload::Function {
            arguments: "{\"b\":1,\"a\":2}".to_string(),
        },
        "/work",
    );
    let b = fingerprint(
        "exec_command",
        &ToolPayload::Function {
            arguments: "{ \"a\": 2, \"b\": 1 }".to_string(),
        },
        "/work",
    );
    assert_eq!(a, b, "key order must not split one loop into two");
}

#[test]
fn fingerprints_separate_tools_arguments_and_environment() {
    let base = fingerprint(
        "exec_command",
        &ToolPayload::Custom { input: "x".into() },
        "/w",
    );
    assert_ne!(
        base,
        fingerprint(
            "apply_patch",
            &ToolPayload::Custom { input: "x".into() },
            "/w"
        )
    );
    assert_ne!(
        base,
        fingerprint(
            "exec_command",
            &ToolPayload::Custom { input: "y".into() },
            "/w"
        )
    );
    assert_ne!(
        base,
        fingerprint(
            "exec_command",
            &ToolPayload::Custom { input: "x".into() },
            "/other"
        )
    );
    assert_ne!(
        base,
        fingerprint(
            "exec_command",
            &ToolPayload::Custom { input: "x".into() },
            "/elsewhere"
        )
    );
}
