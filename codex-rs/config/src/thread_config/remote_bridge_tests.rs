use super::*;
use pretty_assertions::assert_eq;

#[test]
fn remote_bridge_values_are_strict_and_roundtrip_with_identity() {
    for (value, expected) in [
        ("rig", codex_model_provider_info::ChatBridge::Rig),
        ("native", codex_model_provider_info::ChatBridge::Native),
    ] {
        let provider = proto::ModelProvider {
            id: "custom".into(),
            name: "Custom".into(),
            wire_api: proto::WireApi::Responses as i32,
            experimental_bridge: Some(value.into()),
            ..Default::default()
        };
        let (id, info) = model_provider_from_proto(provider).unwrap();
        assert_eq!(id, "custom");
        assert_eq!(info.provider_id.as_deref(), Some("custom"));
        assert_eq!(info.experimental_bridge, Some(expected));
    }
    // "Native" is not a value; "genai" named the legacy bridge until it was
    // removed (2026-12-15). Both are refused as unknown.
    for value in ["Native", "genai"] {
        let provider = proto::ModelProvider {
            id: "custom".into(),
            wire_api: proto::WireApi::Responses as i32,
            experimental_bridge: Some(value.into()),
            ..Default::default()
        };
        assert!(
            model_provider_from_proto(provider).is_err(),
            "{value}: must be refused as an unknown bridge"
        );
    }
}
