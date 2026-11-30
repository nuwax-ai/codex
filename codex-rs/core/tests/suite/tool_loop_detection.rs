#![cfg(not(target_os = "windows"))]
//! End-to-end contract for tool-loop detection: four identical malformed patches run,
//! the fourth result carries an advisory, the fifth call is blocked before execution,
//! and the turn ends instead of asking the model a sixth time.

use codex_config::config_toml::LoopDetectionMode;
use core_test_support::responses;
use core_test_support::responses::ev_apply_patch_custom_tool_call;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::test_codex::test_codex;

/// A patch the parser rejects the same way every time.
const INVALID_PATCH: &str = "*** Begin Patch\n*** This is not a valid patch\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_invalid_patch_is_blocked_before_the_fifth_run() -> anyhow::Result<()> {
    let server = start_mock_server().await;
    let mut builder = test_codex().with_config(|config| {
        config.loop_detection = LoopDetectionMode::Enforce;
    });
    let test = builder.build(&server).await?;

    // Five identical malformed patches, one per model response.
    let mut mocks = Vec::new();
    for index in 1..=5 {
        let response = sse(vec![
            ev_response_created(&format!("resp-{index}")),
            ev_apply_patch_custom_tool_call(&format!("call-{index}"), INVALID_PATCH),
            ev_completed(&format!("resp-{index}")),
        ]);
        mocks.push(responses::mount_sse_once(&server, response).await);
    }

    test.submit_turn("apply the patch").await?;

    // Exactly five model responses were asked for. The fifth call was refused before it
    // ran, so no sixth response was needed; had it run it would have failed again and the
    // turn would have asked for one more.
    let requests = server.received_requests().await.unwrap_or_default();
    let model_requests: Vec<_> = requests
        .iter()
        .filter(|request| request.url.path().ends_with("/responses"))
        .collect();
    assert_eq!(
        model_requests.len(),
        5,
        "the blocked call must end the turn, not feed another request"
    );

    // The third failure's result — carried by the fourth request — holds the advisory.
    let fourth = mocks[3].single_request();
    assert!(
        fourth.body_contains_text("the previous 2 identical calls"),
        "the model must be warned before the block: {:?}",
        fourth.body_json()
    );

    // The fourth failure's result (carried by the fifth request) is still the tool's own
    // error text, i.e. the call ran and was counted.
    let fifth = mocks[4].single_request();
    assert!(
        fifth.body_contains_text("apply_patch verification failed"),
        "the fifth request must carry the fourth failure: {:?}",
        fifth.body_json()
    );
    Ok(())
}
