use super::*;

/// Log masking was removed: a config error is only ever read by whoever runs
/// the CLI, and hiding the offending value hid the field that broke. The value
/// must therefore reach the message intact.
#[test]
fn config_error_text_keeps_the_offending_value() {
    let error = RedactedConfigError::new(
        "invalid type: integer `987654`, expected a string\nin `api_key`\n\nin `model_providers`",
    );
    let rendered = error.to_string();
    assert!(
        rendered.contains("987654"),
        "the offending value must stay visible: {rendered}"
    );
    assert!(
        !rendered.contains("<redacted>"),
        "no masking marker expected: {rendered}"
    );
    assert!(
        rendered.contains("in `api_key`"),
        "context lost: {rendered}"
    );
}

/// `format_config_error` must agree with the wrapper above.
#[test]
fn format_config_error_keeps_the_offending_value() {
    let error = ConfigError {
        path: std::path::PathBuf::from("config.toml"),
        range: TextRange {
            start: TextPosition { line: 1, column: 1 },
            end: TextPosition { line: 1, column: 2 },
        },
        message: "invalid type: integer `4242`, expected a string".to_string(),
    };
    let rendered = format_config_error(&error, "api_key = 4242\n");
    assert!(
        rendered.contains("4242"),
        "the offending value must stay visible: {rendered}"
    );
    assert!(!rendered.contains("<redacted>"), "no masking: {rendered}");
}
