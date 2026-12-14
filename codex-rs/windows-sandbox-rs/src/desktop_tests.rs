use super::DesktopPolicy;
use super::LaunchDesktop;
use super::PRIVATE_DESKTOP_PREFIX;
use super::StationNameError;
use super::StationNameRead;
use super::current_window_station_name;
use super::launch_desktop_name;
use super::shared_private_desktop_for_user;
use super::startup_name_for;
use super::station_name_from;
use super::station_name_with;
use crate::resolved_permissions::ResolvedWindowsSandboxPermissions;
use crate::setup::SandboxSetupRequest;
use crate::setup::SetupRootOverrides;
use crate::spawn_prep::legacy_session_capability_roots;
use crate::spawn_prep::prepare_legacy_session_security;
use crate::winutil::to_wide;
use anyhow::Result;
use codex_protocol::models::PermissionProfile;
use codex_protocol::permissions::NetworkSandboxPolicy;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use rand::Rng;
use rand::SeedableRng;
use rand::rngs::SmallRng;
use std::cell::RefCell;
use std::collections::HashMap;
use std::os::windows::io::FromRawHandle;
use std::os::windows::io::OwnedHandle;
use std::path::Path;
use std::rc::Rc;
use tempfile::TempDir;
use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::NetworkManagement::NetManagement::DNLEN;
use windows_sys::Win32::NetworkManagement::NetManagement::UNLEN;
use windows_sys::Win32::Security::Authentication::Identity::GetUserNameExW;
use windows_sys::Win32::Security::Authentication::Identity::NameSamCompatible;

#[test]
fn private_desktop_rejects_interactive_and_injected_names() {
    for name in [
        "Default",
        r"Winsta0\Default",
        "CodexSandboxDesktop-",
        r"CodexSandboxDesktop-abcd\Default",
        "CodexSandboxDesktop-abcd\0Default",
        "CodexSandboxDesktop-0123456789abcdef0123456789abcdef0",
    ] {
        assert!(
            LaunchDesktop::open_private(name, /*logs_base_dir*/ None).is_err(),
            "{name:?}"
        );
    }
}

#[test]
fn opening_missing_private_desktop_does_not_create_or_fall_back() {
    let name = format!(
        "{PRIVATE_DESKTOP_PREFIX}{:032x}",
        SmallRng::from_entropy().r#gen::<u128>(),
    );
    assert!(LaunchDesktop::open_private(&name, /*logs_base_dir*/ None).is_err());
}

#[test]
fn shared_desktop_survives_launch_handles_and_concurrent_requests() -> Result<()> {
    let policy = DesktopPolicy {
        uses_write_capabilities: false,
        capability_sids: Default::default(),
        network_enabled: false,
        network_proxy_restricting_sid: None,
        read_roots: Some(Default::default()),
        write_roots: Default::default(),
        deny_read_paths: Default::default(),
        deny_write_paths: Default::default(),
    };
    let account = current_account_name()?;
    let names = std::thread::scope(|scope| {
        let workers = [(); 4].map(|_| {
            let account = &account;
            let policy = &policy;
            scope.spawn(move || {
                shared_private_desktop_for_user(account, policy, /*logs_base_dir*/ None)
            })
        });
        workers
            .into_iter()
            .map(|worker| worker.join().expect("desktop request panicked"))
            .collect::<Result<Vec<_>>>()
    })?;
    let name = names[0].clone();
    assert_eq!(names, vec![name.clone(); 4]);
    drop(LaunchDesktop::open_private(
        &name, /*logs_base_dir*/ None,
    )?);
    assert_eq!(
        shared_private_desktop_for_user(
            &account.to_ascii_lowercase(),
            &policy,
            /*logs_base_dir*/ None
        )?,
        name,
    );
    drop(LaunchDesktop::open_private(
        &name, /*logs_base_dir*/ None,
    )?);
    Ok(())
}

#[test]
fn shared_desktop_reuses_only_equivalent_permissions() -> Result<()> {
    let temp = TempDir::new()?;
    let workspace = temp.path().join("workspace");
    let readable = temp.path().join("readable");
    let writable = temp.path().join("writable");
    for path in [&workspace, &readable, &writable] {
        std::fs::create_dir(path)?;
    }
    let codex_home = temp.path().join("codex-home");
    let permissions = workspace_permissions(&workspace)?;
    let env = HashMap::new();
    let account = current_account_name()?;
    let sids = ["S-1-5-21-10-20-30-40".into(), "S-1-5-21-10-20-30-41".into()];
    let proxy_sid = "S-1-5-21-50-60-70-80";
    let overrides = || SetupRootOverrides {
        read_roots: Some(vec![readable.clone()]),
        write_roots: Some(vec![workspace.clone(), writable.clone()]),
        ..Default::default()
    };
    let desktop = |overrides, capability_sids: &[String], network_proxy_restricting_sid| {
        let policy = DesktopPolicy::elevated(
            SandboxSetupRequest {
                permissions: &permissions,
                command_cwd: &workspace,
                env_map: &env,
                codex_home: &codex_home,
                proxy_enforced: true,
            },
            overrides,
            capability_sids,
            Some(network_proxy_restricting_sid),
        )?;
        shared_private_desktop_for_user(&account, &policy, /*logs_base_dir*/ None)
    };
    let name = desktop(overrides(), &sids, proxy_sid)?;
    assert_eq!(
        desktop(
            SetupRootOverrides {
                read_roots: Some(vec![readable.clone(), readable.clone()]),
                write_roots: Some(vec![
                    writable.join("..").join("writable"),
                    workspace.clone(),
                    writable.clone(),
                ]),
                ..Default::default()
            },
            &[sids[1].clone(), sids[0].clone(), sids[1].clone()],
            proxy_sid,
        )?,
        name,
    );
    for (reason, changed) in [
        (
            "read roots",
            SetupRootOverrides {
                read_roots: Some(vec![workspace.clone()]),
                ..overrides()
            },
        ),
        (
            "write roots",
            SetupRootOverrides {
                write_roots: Some(vec![workspace.clone()]),
                ..overrides()
            },
        ),
        (
            "deny reads",
            SetupRootOverrides {
                deny_read_paths: Some(vec![readable.clone()]),
                ..overrides()
            },
        ),
        (
            "deny writes",
            SetupRootOverrides {
                deny_write_paths: Some(vec![writable.clone()]),
                ..overrides()
            },
        ),
    ] {
        let changed_name = desktop(changed, &sids, proxy_sid)?;
        assert_ne!(changed_name, name, "{reason}");
        drop(LaunchDesktop::open_private(
            &changed_name,
            /*logs_base_dir*/ None,
        )?);
    }
    assert_ne!(desktop(overrides(), &sids[..1], proxy_sid)?, name);
    assert_ne!(desktop(overrides(), &sids, "S-1-5-21-50-60-70-81")?, name,);
    assert_eq!(desktop(overrides(), &sids, proxy_sid)?, name);
    Ok(())
}

#[test]
fn legacy_desktop_reuses_only_equivalent_permissions() -> Result<()> {
    let temp = TempDir::new()?;
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let codex_home = temp.path().join("codex-home");
    let permissions = workspace_permissions(&workspace)?;
    let env = HashMap::new();
    let security = prepare_legacy_session_security(
        /*uses_write_capabilities*/ true,
        &codex_home,
        &workspace,
        legacy_session_capability_roots(&permissions, &workspace, &env, &codex_home),
    )?;
    let _token = unsafe { OwnedHandle::from_raw_handle(security.h_token as *mut _) };
    let desktop = |deny_write_paths| {
        LaunchDesktop::prepare_legacy(
            &permissions,
            &workspace,
            &env,
            &security,
            deny_write_paths,
            /*logs_base_dir*/ None,
        )
    };
    let first = desktop(&[])?;
    let name = first.startup_name.clone();
    drop(first);
    assert_eq!(desktop(&[])?.startup_name, name);
    assert_ne!(
        desktop(std::slice::from_ref(&workspace))?.startup_name,
        name
    );
    assert_eq!(desktop(&[])?.startup_name, name);
    Ok(())
}

fn current_account_name() -> Result<String> {
    // Bazel does not provide USERDOMAIN or USERNAME in the test environment.
    let mut account = [0; (DNLEN + UNLEN + 2) as usize];
    let mut length = account.len() as u32;
    if !unsafe { GetUserNameExW(NameSamCompatible, account.as_mut_ptr(), &mut length) } {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(String::from_utf16(&account[..length as usize])?)
}

fn workspace_permissions(workspace: &Path) -> Result<ResolvedWindowsSandboxPermissions> {
    ResolvedWindowsSandboxPermissions::try_from_permission_profile_for_workspace_roots(
        &PermissionProfile::workspace_write_with(
            &[],
            NetworkSandboxPolicy::Restricted,
            /*exclude_tmpdir_env_var*/ true,
            /*exclude_slash_tmp*/ true,
        ),
        &[AbsolutePathBuf::from_absolute_path(workspace)?],
    )
}

#[test]
fn launch_desktop_name_names_the_station_the_desktop_lives_in() {
    // Interactive session: the caller's station is WinSta0, so the name is what it was.
    assert_eq!(
        launch_desktop_name(Some("WinSta0"), "CodexSandboxDesktop-ab12"),
        r"WinSta0\CodexSandboxDesktop-ab12",
    );
    // SSH / session 0: the station is Service-0x0-<LUID>$. Naming WinSta0 there
    // points the child at a desktop that does not exist, and every process that
    // initializes USER32 exits with STATUS_DLL_INIT_FAILED.
    assert_eq!(
        launch_desktop_name(Some("Service-0x0-c62a1d1$"), "CodexSandboxDesktop-ab12"),
        r"Service-0x0-c62a1d1$\CodexSandboxDesktop-ab12",
    );
    // No station to name: keep the name used so far.
    assert_eq!(
        launch_desktop_name(None, "CodexSandboxDesktop-ab12"),
        r"WinSta0\CodexSandboxDesktop-ab12",
    );
}

/// A recording stand-in for one `GetUserObjectInformationW(UOI_NAME)` call:
/// notes the capacity it was given in bytes and answers `answer`.
fn recording_read<'a>(
    reads: &'a Rc<RefCell<Vec<u32>>>,
    answer: impl Fn(u32, usize) -> StationNameRead + 'a,
) -> impl FnMut(&mut [u16]) -> StationNameRead + 'a {
    move |buffer| {
        let provided = (buffer.len() * 2) as u32;
        reads.borrow_mut().push(provided);
        answer(provided, reads.borrow().len())
    }
}

#[test]
fn station_name_is_read_in_one_call_whenever_it_fits() {
    for name in ["WinSta0", "Service-0x0-c62a1d1$", "窗口站-日本語-😀"] {
        let units: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let reads = Rc::new(RefCell::new(Vec::new()));
        let record = Rc::clone(&reads);
        let result = station_name_with(move |buffer| {
            let provided = (buffer.len() * 2) as u32;
            record.borrow_mut().push(provided);
            if buffer.len() < units.len() {
                return Err((ERROR_INSUFFICIENT_BUFFER, Some((units.len() * 2) as u32)));
            }
            buffer[..units.len()].copy_from_slice(&units);
            Ok((units.len() * 2) as u32)
        });
        assert_eq!(result.as_deref(), Ok(name), "{name}");
        assert_eq!(*reads.borrow(), [512], "{name}");
    }
}

#[test]
fn station_name_grows_once_when_the_first_read_is_short() {
    // 400 units plus the NUL: 802 bytes, past the first 512 and within the ceiling.
    let name = "S".repeat(400);
    let units: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let reads = Rc::new(RefCell::new(Vec::new()));
    let record = Rc::clone(&reads);
    let result = station_name_with(move |buffer| {
        let provided = (buffer.len() * 2) as u32;
        record.borrow_mut().push(provided);
        if buffer.len() < units.len() {
            return Err((ERROR_INSUFFICIENT_BUFFER, Some((units.len() * 2) as u32)));
        }
        buffer[..units.len()].copy_from_slice(&units);
        Ok((units.len() * 2) as u32)
    });
    assert_eq!(result.as_deref(), Ok(name.as_str()));
    assert_eq!(*reads.borrow(), [512, 802]);
}

#[test]
fn station_name_failure_names_the_stage_and_never_reads_more_than_twice() {
    // Refused with no length to grow for: one read, and the diagnostic says attempt 1.
    let reads = Rc::new(RefCell::new(Vec::new()));
    let read = recording_read(&reads, |_, _| Err((ERROR_ACCESS_DENIED, None)));
    assert_eq!(
        station_name_with(read),
        Err(StationNameError::ReadName {
            attempt: 1,
            code: ERROR_ACCESS_DENIED,
            provided: 512,
            needed: None
        })
    );
    assert_eq!(*reads.borrow(), [512]);

    // Grown as asked, then refused again: two reads, attempt 2.
    let reads = Rc::new(RefCell::new(Vec::new()));
    let read = recording_read(&reads, |_, call| match call {
        1 => Err((ERROR_INSUFFICIENT_BUFFER, Some(802))),
        _ => Err((ERROR_ACCESS_DENIED, None)),
    });
    assert_eq!(
        station_name_with(read),
        Err(StationNameError::ReadName {
            attempt: 2,
            code: ERROR_ACCESS_DENIED,
            provided: 802,
            needed: None
        })
    );
    assert_eq!(*reads.borrow(), [512, 802]);

    // Lengths that cannot be a name are not retried: no growth, attempt 1.
    for needed in [0, 1, 513, 64 * 1024 + 2, u32::MAX] {
        let reads = Rc::new(RefCell::new(Vec::new()));
        let read = recording_read(&reads, move |_, _| {
            Err((ERROR_INSUFFICIENT_BUFFER, Some(needed)))
        });
        assert_eq!(
            station_name_with(read),
            Err(StationNameError::ReadName {
                attempt: 1,
                code: ERROR_INSUFFICIENT_BUFFER,
                provided: 512,
                needed: Some(needed)
            }),
            "needed={needed}"
        );
        assert_eq!(*reads.borrow(), [512], "needed={needed}");
    }

    // Only a short buffer justifies a retry. Any other failure is reported as is.
    for (code, needed) in [
        (ERROR_ACCESS_DENIED, None),
        (ERROR_ACCESS_DENIED, Some(802)),
    ] {
        let reads = Rc::new(RefCell::new(Vec::new()));
        let read = recording_read(&reads, move |_, _| Err((code, needed)));
        assert_eq!(
            station_name_with(read),
            Err(StationNameError::ReadName {
                attempt: 1,
                code,
                provided: 512,
                needed
            })
        );
        assert_eq!(*reads.borrow(), [512]);
    }

    // The ceiling itself is still a length to grow to, and a good second read completes.
    let reads = Rc::new(RefCell::new(Vec::new()));
    let record = Rc::clone(&reads);
    let result = station_name_with(move |buffer| {
        let provided = (buffer.len() * 2) as u32;
        record.borrow_mut().push(provided);
        match record.borrow().len() {
            1 => Err((ERROR_INSUFFICIENT_BUFFER, Some(64 * 1024))),
            _ => {
                buffer[0] = b'W' as u16;
                Ok(4)
            }
        }
    });
    assert_eq!(result.as_deref(), Ok("W"));
    assert_eq!(*reads.borrow(), [512, 64 * 1024]);
}

#[test]
fn station_name_rejects_results_that_are_not_a_name() {
    let read_as = |fill: fn(&mut [u16]), written: u32| {
        let mut reads = 0;
        let result = station_name_with(|buffer| {
            reads += 1;
            fill(buffer);
            Ok(written)
        });
        (result, reads)
    };
    let nothing: fn(&mut [u16]) = |_: &mut [u16]| {};
    let unterminated: fn(&mut [u16]) = |buffer: &mut [u16]| buffer.fill(b'W' as u16);
    let lone_surrogate: fn(&mut [u16]) = |buffer: &mut [u16]| {
        buffer[0] = 0xD800;
        buffer[1] = 0;
    };
    let interior_nul: fn(&mut [u16]) = |buffer: &mut [u16]| {
        buffer[0] = b'W' as u16;
        buffer[2] = b'X' as u16;
    };
    for (reason, fill, written) in [
        ("empty result", nothing, 0),
        ("odd byte count", nothing, 3),
        ("byte count exceeds buffer", nothing, 1026),
        ("not NUL-terminated", unterminated, 512),
        ("not NUL-terminated", interior_nul, 6),
        ("NUL inside name", interior_nul, 8),
        ("empty name", nothing, 2),
        ("not valid UTF-16", lone_surrogate, 4),
    ] {
        assert_eq!(
            read_as(fill, written),
            (Err(StationNameError::InvalidName(reason)), 1),
            "{reason}"
        );
    }
    // Units past the reported count are not part of the name.
    assert_eq!(
        station_name_from(&[b'W' as u16, 0, b'X' as u16, 0], 4).as_deref(),
        Ok("W")
    );
}

#[test]
fn station_name_errors_say_where_they_stopped() {
    assert_eq!(
        StationNameError::GetStation(Some(6)).to_string(),
        "stage=get window station error=6"
    );
    assert_eq!(
        StationNameError::GetStation(None).to_string(),
        "stage=get window station (no error code)"
    );
    assert_eq!(
        StationNameError::ReadName {
            attempt: 1,
            code: 122,
            provided: 512,
            needed: Some(u32::MAX)
        }
        .to_string(),
        "stage=read name attempt=1 error=122 provided=512 bytes needed=4294967295 bytes"
    );
    assert_eq!(
        StationNameError::InvalidName("empty name").to_string(),
        "stage=validate name: empty name"
    );
}

#[test]
fn startup_name_falls_back_to_winsta0_with_one_warning() -> Result<()> {
    let failure = StationNameError::ReadName {
        attempt: 2,
        code: ERROR_ACCESS_DENIED,
        provided: 802,
        needed: None,
    };
    let logs = TempDir::new()?;
    let startup = startup_name_for(
        Err(failure.clone()),
        "CodexSandboxDesktop-ab12",
        Some(logs.path()),
    );
    assert_eq!(startup, to_wide(r"WinSta0\CodexSandboxDesktop-ab12"));
    let log = std::fs::read_dir(logs.path())?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(log.len(), 1, "{log:?}");
    let warnings: Vec<String> = std::fs::read_to_string(log[0].path())?
        .lines()
        .filter(|line| line.contains("window station lookup failed"))
        .map(ToOwned::to_owned)
        .collect();
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].contains(&format!("({failure})")),
        "{}",
        warnings[0]
    );
    assert!(
        warnings[0].contains(r"launching on WinSta0\CodexSandboxDesktop-ab12"),
        "{}",
        warnings[0]
    );

    // Without a log directory the fallback is the same and nothing is written.
    assert_eq!(
        startup_name_for(
            Err(StationNameError::GetStation(None)),
            "CodexSandboxDesktop-ab12",
            None
        ),
        to_wide(r"WinSta0\CodexSandboxDesktop-ab12")
    );

    // A named station is used as is and leaves no warning.
    let quiet = TempDir::new()?;
    assert_eq!(
        startup_name_for(
            Ok("Service-0x0-c62a1d1$".to_owned()),
            "CodexSandboxDesktop-ab12",
            Some(quiet.path())
        ),
        to_wide(r"Service-0x0-c62a1d1$\CodexSandboxDesktop-ab12")
    );
    assert_eq!(std::fs::read_dir(quiet.path())?.count(), 0);
    Ok(())
}

#[test]
fn a_launch_desktop_is_named_in_the_callers_window_station() {
    let station =
        current_window_station_name().expect("the test process is attached to a window station");
    let created = LaunchDesktop::prepare(None).expect("create a private desktop");
    // `startup_name` is NUL-terminated for `STARTUPINFOW.lpDesktop`, exactly once.
    let assert_terminated = |startup_name: &[u16]| {
        assert_eq!(startup_name.last(), Some(&0));
        assert!(!startup_name[..startup_name.len() - 1].contains(&0));
    };
    assert_terminated(&created.startup_name);
    let startup = String::from_utf16_lossy(&created.startup_name[..created.startup_name.len() - 1]);
    assert_eq!(
        startup,
        format!("{station}\\{}", created._private_desktop.name)
    );
    let opened = LaunchDesktop::open_private(&created._private_desktop.name, None)
        .expect("open the private desktop that was just created");
    assert_terminated(&opened.startup_name);
    assert_eq!(opened.startup_name, created.startup_name);
}
