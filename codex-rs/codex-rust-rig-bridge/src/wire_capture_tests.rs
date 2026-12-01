//! Wire-capture contract tests: a slot records what it is given, in order,
//! and never reopens for a chunk that arrives after an error.

use std::path::PathBuf;
use std::sync::Arc;

use bytes::Bytes;
use futures::StreamExt;
use futures::executor::block_on;

use super::Capture;
use super::Slot;
use super::SlotState;

fn temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "wire-capture-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn stream_of(chunks: Vec<&'static [u8]>) -> rig_core::http_client::BoxedStream {
    let items: Vec<Result<Bytes, rig_core::http_client::Error>> = chunks
        .into_iter()
        .map(|chunk| Ok(Bytes::from_static(chunk)))
        .collect();
    Box::pin(futures::stream::iter(items)) as rig_core::http_client::BoxedStream
}

#[test]
fn writes_the_request_and_the_streamed_response_in_order() {
    let dir = temp_dir("stream");
    let capture = Arc::new(Capture::at(dir.clone()).expect("capture"));
    let run_dir = capture.dir.clone();
    let body = br#"{"model":"mimo-v2.6-flash","stream":true}"#;
    let slot = capture
        .begin(
            "anthropic",
            "POST",
            "https://gateway.example/anthropic/messages",
            &[("x-api-key".to_string(), "secret".to_string())],
            body,
        )
        .expect("slot");

    let teed = slot.tee_stream(stream_of(vec![
        b"event: message_start\ndata: {}\n\n",
        b"event: content_block_delta\ndata: {\"type\":\"thinking_delta\"}\n\n",
    ]));
    let drained: Vec<_> = block_on(teed.collect());

    assert_eq!(drained.len(), 2, "the tee must pass every chunk through");
    let request_body =
        std::fs::read(run_dir.join("0001-anthropic.request.body")).expect("body file");
    assert_eq!(request_body, body);
    let summary =
        std::fs::read_to_string(run_dir.join("0001-anthropic.request.json")).expect("json");
    assert!(summary.contains("\"method\": \"POST\""));
    assert!(
        summary.contains("secret"),
        "local debugging keeps headers verbatim"
    );
    let response = std::fs::read(run_dir.join("0001-anthropic.response.sse")).expect("sse file");
    assert_eq!(
        String::from_utf8_lossy(&response),
        "event: message_start\ndata: {}\n\nevent: content_block_delta\ndata: {\"type\":\"thinking_delta\"}\n\n"
    );
}

#[test]
fn numbers_each_call_separately() {
    let dir = temp_dir("sequence");
    let capture = Arc::new(Capture::at(dir.clone()).expect("capture"));
    let run_dir = capture.dir.clone();
    capture.begin(
        "chat",
        "POST",
        "https://gateway.example/v1/chat/completions",
        &[],
        b"{}",
    );
    capture.begin(
        "chat",
        "POST",
        "https://gateway.example/v1/chat/completions",
        &[],
        b"{}",
    );

    assert!(run_dir.join("0001-chat.request.body").exists());
    assert!(run_dir.join("0002-chat.request.body").exists());
}

#[test]
fn records_a_transport_error_and_stops_appending() {
    let dir = temp_dir("error");
    let capture = Arc::new(Capture::at(dir.clone()).expect("capture"));
    let run_dir = capture.dir.clone();
    let slot = capture
        .begin(
            "anthropic",
            "POST",
            "https://gateway.example/anthropic/messages",
            &[],
            b"{}",
        )
        .expect("slot");

    slot.record_error("connection reset");
    slot.record_error("late chunk");

    let response =
        std::fs::read_to_string(run_dir.join("0001-anthropic.response.sse")).expect("sse");
    assert!(response.contains("connection reset"));
    assert!(
        !response.contains("late chunk"),
        "a closed slot must not accept later writes"
    );
}

#[test]
fn records_a_lazily_read_body() {
    let dir = temp_dir("lazy");
    let capture = Arc::new(Capture::at(dir.clone()).expect("capture"));
    let run_dir = capture.dir.clone();
    let slot = capture
        .begin(
            "chat",
            "POST",
            "https://gateway.example/v1/chat/completions",
            &[],
            b"{}",
        )
        .expect("slot");

    let body: rig_core::http_client::LazyBody =
        Box::pin(async { Ok(Bytes::from_static(b"{\"ok\":true}")) });
    let bytes = block_on(slot.tee_lazy(body)).expect("body");
    assert_eq!(&bytes[..], b"{\"ok\":true}");
    let response = std::fs::read_to_string(run_dir.join("0001-chat.response.sse")).expect("sse");
    assert_eq!(response, "{\"ok\":true}");
}

#[test]
fn stops_at_the_response_cap_and_closes_the_slot() {
    let dir = temp_dir("cap");
    let path = dir.join("capped.sse");
    let file = std::fs::File::create(&path).expect("response file");
    let slot = Arc::new(Slot {
        label: "cap".to_string(),
        cap_bytes: 8,
        state: std::sync::Mutex::new(SlotState {
            file: Some(file),
            written: 0,
        }),
    });

    slot.append(b"12345");
    slot.append(b"6789"); // would cross 8 bytes: dropped whole, never truncated mid-chunk
    slot.append(b"x"); // the slot stays closed
    slot.finish();

    assert_eq!(std::fs::read_to_string(&path).expect("sse"), "12345");
}

#[test]
fn two_instances_sharing_a_root_do_not_overwrite_each_other() {
    let dir = temp_dir("shared-root");
    let first = Arc::new(Capture::at(dir.clone()).expect("first"));
    let second = Arc::new(Capture::at(dir.clone()).expect("second"));

    assert_ne!(
        first.dir, second.dir,
        "each process needs its own run directory, or 0001 collides"
    );
    for capture in [&first, &second] {
        capture.begin("anthropic", "POST", "https://gw/messages", &[], b"{}");
        assert!(capture.dir.join("0001-anthropic.request.body").exists());
    }
}

#[cfg(unix)]
#[test]
fn run_directories_and_files_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("perms");
    let capture = Arc::new(Capture::at(dir.clone()).expect("capture"));
    capture.begin("anthropic", "POST", "https://gw/messages", &[], b"{}");

    let dir_mode = std::fs::metadata(&capture.dir)
        .expect("dir")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        dir_mode, 0o700,
        "the run directory holds prompts and auth headers"
    );
    let file_mode = std::fs::metadata(capture.dir.join("0001-anthropic.request.json"))
        .expect("json")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(file_mode, 0o600, "captures must not be world readable");
}

/// Reusing an existing path would keep its permissions (`DirBuilder::mode` and
/// `OpenOptions::mode` only apply to what this process creates), so both are
/// exclusive.
#[test]
fn capture_paths_are_never_reused() {
    let dir = temp_dir("exclusive");

    let existing_dir = dir.join("existing-run");
    std::fs::create_dir(&existing_dir).expect("seed dir");
    let dir_error = super::create_private_dir(&existing_dir).expect_err("must not adopt a dir");
    assert_eq!(dir_error.kind(), std::io::ErrorKind::AlreadyExists);

    let existing_file = dir.join("0001-anthropic.request.body");
    std::fs::write(&existing_file, b"seeded").expect("seed file");
    let file_error = super::create_private(&existing_file).expect_err("must not truncate a file");
    assert_eq!(file_error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(
        std::fs::read(&existing_file).expect("survives"),
        b"seeded",
        "the seeded file must keep its contents"
    );
}

/// Windows has no mode bits, so the capture directory must have been narrowed
/// to the current user through its DACL. Found the hard way: the first version
/// of the ACL code type-checked and even ran without error on some paths, but
/// a dangling SID pointer and a missing `DACL_SECURITY_INFORMATION` flag made
/// `Capture::at` fail with os error 87 / 122 on a real Windows host.
#[cfg(windows)]
#[test]
fn windows_capture_dir_is_readable_by_the_current_user_only() {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetTokenInformation, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    /// `ACCESS_ALLOWED_ACE_TYPE` from `Win32::System::SystemServices` (0x0, a
    /// fixed SDK value); spelled out here to avoid pulling that feature in.
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0x0;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    fn wide(path: &std::path::Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let dir = temp_dir("acl");
    let capture = Arc::new(Capture::at(dir.clone()).expect("capture"));
    let run_dir = capture.dir.clone();
    assert!(run_dir.is_dir(), "run dir exists");

    // SAFETY: handles are closed on every path; buffers are sized from the
    // length Win32 reports; the DACL pointer is not freed because it points
    // into the descriptor `GetNamedSecurityInfoW` allocated and we leak that
    // descriptor for the duration of the test.
    unsafe {
        // Current user SID.
        let mut token: HANDLE = std::ptr::null_mut();
        assert_ne!(
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token),
            0
        );
        let mut len = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
        let mut buffer = vec![0u8; len.max(24) as usize];
        let ok =
            GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), len, &mut len) != 0;
        windows_sys::Win32::Foundation::CloseHandle(token);
        assert!(ok, "GetTokenInformation");
        let user_sid = (*(buffer.as_ptr() as *const TOKEN_USER)).User.Sid;

        // DACL of the run directory.
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let status = GetNamedSecurityInfoW(
            wide(&run_dir).as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(status, 0, "GetNamedSecurityInfoW: os error {status}");
        assert!(!dacl.is_null(), "the directory has a DACL");

        let ace_count = (*dacl).AceCount;
        assert_eq!(ace_count, 1, "exactly one ACE: the current user");
        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
        assert_ne!(GetAce(dacl, 0, &mut ace), 0);
        let header = &*(ace as *const ACE_HEADER);
        assert_eq!(header.AceType, ACCESS_ALLOWED_ACE_TYPE);
        let allowed = &*(ace as *const ACCESS_ALLOWED_ACE);
        let mask = allowed.Mask;
        let sid: PSID = (&allowed.SidStart as *const u32).cast_mut().cast();
        assert_ne!(
            EqualSid(sid, user_sid),
            0,
            "the ACE is for the current user"
        );
        // FILE_GENERIC_READ includes FILE_READ_DATA (1) and FILE_LIST_DIRECTORY is the same bit.
        assert_ne!(mask & 1, 0, "the current user can read");
    }
}
