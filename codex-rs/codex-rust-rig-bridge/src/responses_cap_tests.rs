use super::wire_output_cap;

/// Both output wires share this cap so the rule cannot drift between them.
#[test]
fn cap_is_limited_to_half_the_window() {
    assert_eq!(wire_output_cap(Some(384_000), Some(243_200)), Some(121_600));
    assert_eq!(wire_output_cap(Some(550), Some(1_100)), Some(550));
    assert_eq!(wire_output_cap(Some(900), Some(1_100)), Some(550));
}

/// No configured window: keep the request verbatim (catalog caps are only
/// dangerous next to a smaller deployment window).
#[test]
fn cap_is_untouched_without_a_window() {
    assert_eq!(wire_output_cap(Some(384_000), None), Some(384_000));
    assert_eq!(wire_output_cap(None, None), None);
    // Under the provider-safe floor: raised, not forwarded as-is.
    assert_eq!(
        wire_output_cap(Some(7), Some(0)),
        Some(super::MIN_WIRE_OUTPUT_TOKENS)
    );
}

/// A missing request value falls back to the window-derived ceiling instead of
/// leaving the provider default unbounded.
#[test]
fn cap_defaults_to_the_ceiling_when_unset() {
    assert_eq!(wire_output_cap(None, Some(1_100)), Some(550));
}

/// A tiny cap (a probe, or a model saved with 1) must never reach the wire: some
/// gateways reject the whole request instead of clamping it.
#[test]
fn raises_caps_below_the_provider_safe_floor() {
    assert_eq!(
        wire_output_cap(Some(1), None),
        Some(super::MIN_WIRE_OUTPUT_TOKENS)
    );
    assert_eq!(
        wire_output_cap(Some(1), Some(1_000_000)),
        Some(super::MIN_WIRE_OUTPUT_TOKENS)
    );
    assert_eq!(
        wire_output_cap(Some(16), None),
        Some(super::MIN_WIRE_OUTPUT_TOKENS)
    );
    assert_eq!(wire_output_cap(Some(32), None), Some(32));
    assert_eq!(wire_output_cap(Some(64), None), Some(64));
}
