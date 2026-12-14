use crate::allow::compute_allow_paths_for_permissions;
use crate::deny_read_acl::plan_deny_read_acl_paths;
use crate::logging;
use crate::path_normalization::canonicalize_path;
use crate::resolved_permissions::ResolvedWindowsSandboxPermissions;
use crate::setup::SandboxSetupRequest;
use crate::setup::SetupRootOverrides;
use crate::setup::build_payload_deny_write_paths;
use crate::setup::build_payload_roots;
use crate::setup::gather_read_roots;
use crate::spawn_prep::LegacySessionSecurity;
use crate::token::get_current_token_for_restriction;
use crate::token::get_logon_sid_bytes;
use crate::token::get_user_sid_bytes;
use crate::winutil::format_last_error;
use crate::winutil::resolve_sid;
use crate::winutil::sid_bytes_from_string;
use crate::winutil::string_from_sid_bytes;
use crate::winutil::to_wide;
use anyhow::Result;
use rand::Rng;
use rand::SeedableRng;
use rand::rngs::SmallRng;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::ffi::c_void;
use std::fmt::Display;
use std::path::Path;
use std::path::PathBuf;
use std::ptr;
use std::sync::Mutex;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Foundation::HLOCAL;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Security::Authorization::EXPLICIT_ACCESS_W;
use windows_sys::Win32::Security::Authorization::GRANT_ACCESS;
use windows_sys::Win32::Security::Authorization::SE_WINDOW_OBJECT;
use windows_sys::Win32::Security::Authorization::SetEntriesInAclW;
use windows_sys::Win32::Security::Authorization::SetSecurityInfo;
use windows_sys::Win32::Security::Authorization::TRUSTEE_IS_SID;
use windows_sys::Win32::Security::Authorization::TRUSTEE_IS_UNKNOWN;
use windows_sys::Win32::Security::Authorization::TRUSTEE_W;
use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
use windows_sys::Win32::Security::PSECURITY_DESCRIPTOR;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::StationsAndDesktops::CloseDesktop;
use windows_sys::Win32::System::StationsAndDesktops::CreateDesktopW;
use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_CREATEMENU;
use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_CREATEWINDOW;
use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_DELETE;
use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_ENUMERATE;
use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_HOOKCONTROL;
use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_JOURNALPLAYBACK;
use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_JOURNALRECORD;
use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_READ_CONTROL;
use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_READOBJECTS;
use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_SWITCHDESKTOP;
use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_WRITE_DAC;
use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_WRITE_OWNER;
use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_WRITEOBJECTS;
use windows_sys::Win32::System::StationsAndDesktops::GetProcessWindowStation;
use windows_sys::Win32::System::StationsAndDesktops::GetUserObjectInformationW;
use windows_sys::Win32::System::StationsAndDesktops::HDESK;
use windows_sys::Win32::System::StationsAndDesktops::OpenDesktopW;

const PRIVATE_DESKTOP_PREFIX: &str = "CodexSandboxDesktop-";

/// `GetUserObjectInformationW` (`nindex`): the object's name.
const UOI_NAME: i32 = 2;

/// Units of the first `UOI_NAME` read. Real station names are a few dozen
/// characters (`Service-0x0-<LUID>$`); a longer one is handled by one retry.
const STATION_NAME_UNITS: usize = 256;

/// Ceiling for the retry. A window station name is never this long; anything
/// above is a length we do not act on.
const MAX_STATION_NAME_BYTES: u32 = 64 * 1024;

/// Why the calling process's window station could not be named. Each variant
/// is one stage of the lookup, so a log line says where it stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
enum StationNameError {
    /// `GetProcessWindowStation` returned NULL. Win32 does not document an
    /// error code for that, so it is reported only when non-zero.
    GetStation(Option<u32>),
    /// `GetUserObjectInformationW` failed; `attempt` is 1 for the first read
    /// and 2 for the retry after growing the buffer (so 1 means no retry was
    /// possible). `needed` is the byte count the API reported, when non-zero.
    ReadName {
        attempt: u8,
        code: u32,
        provided: u32,
        needed: Option<u32>,
    },
    /// The read succeeded but its result is not a usable name.
    InvalidName(&'static str),
}

impl Display for StationNameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::GetStation(code) => match code {
                Some(code) => write!(f, "stage=get window station error={code}"),
                None => write!(f, "stage=get window station (no error code)"),
            },
            Self::ReadName {
                attempt,
                code,
                provided,
                needed,
            } => write!(
                f,
                "stage=read name attempt={attempt} error={code} provided={provided} bytes needed={} bytes",
                needed.map_or("unknown".to_string(), |needed| needed.to_string())
            ),
            Self::InvalidName(reason) => write!(f, "stage=validate name: {reason}"),
        }
    }
}

/// One `GetUserObjectInformationW(UOI_NAME)` call into the buffer it is
/// given. `Ok` carries the byte count the API reports; `Err` carries the
/// error code read right after the call and the byte count the API needs.
type StationNameRead = Result<u32, (u32, Option<u32>)>;

/// Units to grow the buffer to when the first read was refused for lack of
/// space, or `None` when it failed for any other reason or the reported need
/// is not a length to allocate (odd, empty, or beyond anything that can be a
/// station name).
fn retry_units(failure: (u32, Option<u32>), provided: u32) -> Option<usize> {
    let (code, needed) = failure;
    let needed = needed?;
    (code == ERROR_INSUFFICIENT_BUFFER
        && needed > provided
        && (2..=MAX_STATION_NAME_BYTES).contains(&needed)
        && needed.is_multiple_of(2))
    .then_some((needed / 2) as usize)
}

/// The name in `buffer[..written / 2]`: every unit before one final NUL,
/// which must be the last unit reported.
fn station_name_from(buffer: &[u16], written: u32) -> Result<String, StationNameError> {
    let invalid = |reason: &'static str| Err(StationNameError::InvalidName(reason));
    if written == 0 {
        return invalid("empty result");
    }
    if !written.is_multiple_of(2) {
        return invalid("odd byte count");
    }
    let Ok(written) = usize::try_from(written / 2) else {
        return invalid("byte count out of range");
    };
    let Some(units) = buffer.get(..written) else {
        return invalid("byte count exceeds buffer");
    };
    if units.last() != Some(&0) {
        return invalid("not NUL-terminated");
    }
    let name = &units[..units.len() - 1];
    if name.is_empty() {
        return invalid("empty name");
    }
    if name.contains(&0) {
        return invalid("NUL inside name");
    }
    String::from_utf16(name).map_err(|_| StationNameError::InvalidName("not valid UTF-16"))
}

/// Reads a name through `read`, growing the buffer once when the first read
/// reports it needs more than it was given. Never reads more than twice.
fn station_name_with(
    mut read: impl FnMut(&mut [u16]) -> StationNameRead,
) -> Result<String, StationNameError> {
    let mut buffer = vec![0u16; STATION_NAME_UNITS];
    let failure = match read(&mut buffer) {
        Ok(written) => return station_name_from(&buffer, written),
        Err(failure) => failure,
    };
    let (code, needed) = failure;
    let provided = (buffer.len() * 2) as u32;
    let Some(units) = retry_units(failure, provided) else {
        return Err(StationNameError::ReadName {
            attempt: 1,
            code,
            provided,
            needed,
        });
    };
    buffer.resize(units, 0);
    let provided = (buffer.len() * 2) as u32;
    match read(&mut buffer) {
        Ok(written) => station_name_from(&buffer, written),
        Err((code, needed)) => Err(StationNameError::ReadName {
            attempt: 2,
            code,
            provided,
            needed,
        }),
    }
}

/// The window station the calling process is attached to, by name. `Err`
/// names the stage that failed when the process has none or its name cannot
/// be read.
///
/// The private desktop is created there (`CreateDesktopW` always creates in
/// the caller's window station), so this is the station a child has to be
/// pointed at. It is `WinSta0` only in an interactive session: an engine
/// started over SSH, as a service, or by any other session-0 launcher is
/// attached to `Service-0x0-<LUID>$` instead.
fn current_window_station_name() -> Result<String, StationNameError> {
    // SAFETY: plain Win32 calls writing into a buffer this function owns. The
    // station handle belongs to the process and is never closed here.
    unsafe {
        let station = GetProcessWindowStation();
        if station.is_null() {
            return Err(StationNameError::GetStation(match GetLastError() {
                0 => None,
                code => Some(code),
            }));
        }
        station_name_with(|buffer| {
            let mut needed = 0u32;
            let read = GetUserObjectInformationW(
                station,
                UOI_NAME,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 2) as u32,
                &mut needed,
            );
            // Capture the code before anything else can reset it.
            let code = GetLastError();
            if read == 0 {
                Err((code, (needed != 0).then_some(needed)))
            } else {
                Ok(needed)
            }
        })
    }
}

/// The `lpDesktop` string for a private desktop created in `station`.
///
/// Naming a window station other than the one the desktop lives in is not
/// harmless: the child cannot open its desktop and every process that
/// initializes USER32 (PowerShell, whoami) exits with STATUS_DLL_INIT_FAILED.
/// cmd.exe never touches USER32, which is why that reads as "PowerShell is
/// broken in the sandbox". Without a station to name, fall back to the
/// interactive one: that is where a process without a window station can have
/// created a desktop at all.
fn launch_desktop_name(station: Option<&str>, desktop: &str) -> String {
    match station {
        Some(station) => format!("{station}\\{desktop}"),
        None => format!("WinSta0\\{desktop}"),
    }
}

/// `startup_name` for `desktop`: the station it lives in when `station`
/// names it, otherwise the 0.18.88 fallback, logged once to `logs_base_dir`.
fn startup_name_for(
    station: Result<String, StationNameError>,
    desktop: &str,
    logs_base_dir: Option<&Path>,
) -> Vec<u16> {
    match station {
        Ok(station) => to_wide(launch_desktop_name(Some(&station), desktop)),
        Err(err) => {
            let fallback = launch_desktop_name(None, desktop);
            logging::log_note(
                &format!(
                    "private desktop: window station lookup failed ({err}); launching on {fallback}"
                ),
                logs_base_dir,
            );
            to_wide(fallback)
        }
    }
}

const DESKTOP_ALL_ACCESS: u32 = DESKTOP_READOBJECTS
    | DESKTOP_CREATEWINDOW
    | DESKTOP_CREATEMENU
    | DESKTOP_HOOKCONTROL
    | DESKTOP_JOURNALRECORD
    | DESKTOP_JOURNALPLAYBACK
    | DESKTOP_ENUMERATE
    | DESKTOP_WRITEOBJECTS
    | DESKTOP_SWITCHDESKTOP
    | DESKTOP_DELETE
    | DESKTOP_READ_CONTROL
    | DESKTOP_WRITE_DAC
    | DESKTOP_WRITE_OWNER;

const DESKTOP_PARTICIPANT_ACCESS: u32 =
    DESKTOP_ALL_ACCESS & !(DESKTOP_WRITE_DAC | DESKTOP_WRITE_OWNER | DESKTOP_DELETE);

static SHARED_PRIVATE_DESKTOPS: OnceLock<Mutex<HashMap<(String, DesktopPolicy), PrivateDesktop>>> =
    OnceLock::new();

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct DesktopPolicy {
    uses_write_capabilities: bool,
    capability_sids: BTreeSet<Vec<u8>>,
    network_enabled: bool,
    network_proxy_restricting_sid: Option<Vec<u8>>,
    // None denotes the legacy backend's unrestricted reads and different desktop ACLs.
    read_roots: Option<BTreeSet<PathBuf>>,
    write_roots: BTreeSet<PathBuf>,
    deny_read_paths: BTreeSet<PathBuf>,
    deny_write_paths: BTreeSet<PathBuf>,
}

impl DesktopPolicy {
    pub(crate) fn elevated(
        request: SandboxSetupRequest<'_>,
        mut overrides: SetupRootOverrides,
        capability_sids: &[String],
        network_proxy_restricting_sid: Option<&str>,
    ) -> Result<Self> {
        // Match the complete read override passed by credential setup to the ACL helper.
        let runtime = crate::setup::current_setup_runtime();
        overrides.read_roots.get_or_insert_with(|| {
            gather_read_roots(
                request.command_cwd,
                request.permissions,
                request.env_map,
                request.codex_home,
                runtime,
            )
        });
        let (read_roots, write_roots) = build_payload_roots(&request, &overrides, runtime);
        Ok(Self {
            uses_write_capabilities: request
                .permissions
                .uses_write_capabilities_for_cwd(request.command_cwd, request.env_map),
            capability_sids: capability_sids
                .iter()
                .map(|sid| sid_bytes_from_string(sid))
                .collect::<Result<_>>()?,
            network_enabled: request.permissions.network_policy().is_enabled(),
            network_proxy_restricting_sid: network_proxy_restricting_sid
                .map(sid_bytes_from_string)
                .transpose()?,
            read_roots: Some(read_roots.into_iter().collect()),
            write_roots: write_roots.into_iter().collect(),
            deny_read_paths: plan_deny_read_acl_paths(
                overrides.deny_read_paths.as_deref().unwrap_or_default(),
            )?
            .into_iter()
            .collect(),
            deny_write_paths: build_payload_deny_write_paths(&request, overrides.deny_write_paths)
                .into_iter()
                .map(|path| canonicalize_path(&path))
                .collect(),
        })
    }
}

pub struct LaunchDesktop {
    _private_desktop: PrivateDesktop,
    startup_name: Vec<u16>,
}

impl LaunchDesktop {
    pub(crate) fn prepare_legacy(
        permissions: &ResolvedWindowsSandboxPermissions,
        cwd: &Path,
        env: &HashMap<String, String>,
        security: &LegacySessionSecurity,
        additional_deny_write_paths: &[PathBuf],
        logs_base_dir: Option<&Path>,
    ) -> Result<Self> {
        let name = Self::shared_legacy_name(
            permissions,
            cwd,
            env,
            security,
            additional_deny_write_paths,
            logs_base_dir,
        )?;
        Self::open_private(&name, logs_base_dir)
    }

    pub(crate) fn shared_legacy_name(
        permissions: &ResolvedWindowsSandboxPermissions,
        cwd: &Path,
        env: &HashMap<String, String>,
        security: &LegacySessionSecurity,
        additional_deny_write_paths: &[PathBuf],
        logs_base_dir: Option<&Path>,
    ) -> Result<String> {
        let sandbox_sid = unsafe { get_user_sid_bytes(security.h_token)? };
        let sandbox_sid = string_from_sid_bytes(&sandbox_sid).map_err(anyhow::Error::msg)?;
        let paths = compute_allow_paths_for_permissions(permissions, cwd, env);
        let policy = DesktopPolicy {
            uses_write_capabilities: security.readonly_sid.is_none(),
            capability_sids: security
                .readonly_sid_str
                .iter()
                .chain(security.write_root_sids.iter().map(|root| &root.sid_str))
                .map(|sid| sid_bytes_from_string(sid))
                .collect::<Result<_>>()?,
            network_enabled: permissions.network_policy().is_enabled(),
            network_proxy_restricting_sid: None,
            read_roots: None,
            write_roots: paths.allow.into_iter().collect(),
            deny_read_paths: BTreeSet::new(),
            deny_write_paths: paths
                .deny
                .into_iter()
                .chain(additional_deny_write_paths.iter().cloned())
                .map(|path| canonicalize_path(&path))
                .collect(),
        };
        let mut desktops = SHARED_PRIVATE_DESKTOPS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .map_err(|_| anyhow::anyhow!("shared private desktop cache was poisoned"))?;
        let desktop = match desktops.entry((sandbox_sid, policy)) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(PrivateDesktop::create(logs_base_dir)?)
            }
        };
        Ok(desktop.name.clone())
    }

    pub fn prepare(logs_base_dir: Option<&Path>) -> Result<Self> {
        let private_desktop = PrivateDesktop::create(logs_base_dir)?;
        let startup_name = startup_name_for(
            current_window_station_name(),
            &private_desktop.name,
            logs_base_dir,
        );
        Ok(Self {
            _private_desktop: private_desktop,
            startup_name,
        })
    }

    /// Opens the caller-owned private desktop without creating one or falling back to Default.
    pub fn open_private(name: &str, logs_base_dir: Option<&Path>) -> Result<Self> {
        if !name
            .strip_prefix(PRIVATE_DESKTOP_PREFIX)
            .is_some_and(|nonce| {
                !nonce.is_empty()
                    && nonce.len() <= 32
                    && nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
        {
            anyhow::bail!("invalid private desktop name");
        }
        let name_wide = to_wide(name);
        let handle = unsafe {
            OpenDesktopW(
                name_wide.as_ptr(),
                /*dwflags*/ 0,
                /*finherit*/ 0,
                DESKTOP_PARTICIPANT_ACCESS,
            )
        };
        if handle.is_null() {
            anyhow::bail!("OpenDesktopW failed: {}", unsafe { GetLastError() });
        }
        Ok(Self {
            _private_desktop: PrivateDesktop {
                handle,
                name: name.to_owned(),
            },
            startup_name: startup_name_for(current_window_station_name(), name, logs_base_dir),
        })
    }

    pub fn startup_info_desktop(&self) -> *mut u16 {
        self.startup_name.as_ptr() as *mut u16
    }
}

/// Reuses a private desktop only for the same sandbox account and effective permissions.
pub(crate) fn shared_private_desktop_for_user(
    sandbox_username: &str,
    policy: &DesktopPolicy,
    logs_base_dir: Option<&Path>,
) -> Result<String> {
    let sandbox_sid =
        string_from_sid_bytes(&resolve_sid(sandbox_username)?).map_err(anyhow::Error::msg)?;
    let mut desktops = SHARED_PRIVATE_DESKTOPS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .map_err(|_| anyhow::anyhow!("shared private desktop cache was poisoned"))?;
    let key = (sandbox_sid.clone(), policy.clone());
    if let Some(desktop) = desktops.get(&key) {
        return Ok(desktop.name.clone());
    }

    let owner_user_sid = unsafe {
        let token = get_current_token_for_restriction()?;
        let sid = get_user_sid_bytes(token);
        CloseHandle(token);
        sid?
    };
    let owner_user_sid = string_from_sid_bytes(&owner_user_sid).map_err(anyhow::Error::msg)?;
    // CreateProcessWithLogonW shares the caller's logon SID with the sandbox account.
    // Grant ACL-management rights to the caller's user SID instead.
    // https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-createprocesswithlogonw
    let sddl = to_wide(format!(
        "D:P(A;;0x{DESKTOP_ALL_ACCESS:x};;;{owner_user_sid})(A;;0x{DESKTOP_PARTICIPANT_ACCESS:x};;;{sandbox_sid})"
    ));
    let mut security_descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            /*stringsdrevision*/ 1,
            &mut security_descriptor,
            ptr::null_mut(),
        )
    } == 0
    {
        anyhow::bail!(
            "ConvertStringSecurityDescriptorToSecurityDescriptorW failed: {}",
            unsafe { GetLastError() }
        );
    }

    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security_descriptor,
        bInheritHandle: 0,
    };
    let mut rng = SmallRng::from_entropy();
    let name = format!("{PRIVATE_DESKTOP_PREFIX}{:032x}", rng.r#gen::<u128>());
    let name_wide = to_wide(&name);
    let handle = unsafe {
        CreateDesktopW(
            name_wide.as_ptr(),
            ptr::null(),
            ptr::null_mut(),
            /*dwflags*/ 0,
            DESKTOP_ALL_ACCESS,
            &attributes,
        )
    };
    let error = unsafe { GetLastError() };
    unsafe {
        LocalFree(security_descriptor as HLOCAL);
    }
    if handle.is_null() {
        logging::debug_log(
            &format!("CreateDesktopW failed for shared private desktop: {error}"),
            logs_base_dir,
        );
        anyhow::bail!("CreateDesktopW failed for shared private desktop: {error}");
    }

    // Retain ownership across runner exits and idle gaps; different policies stay on separate
    // desktops so GUI hooks do not automatically cross those policies.
    desktops.insert(
        key,
        PrivateDesktop {
            handle,
            name: name.clone(),
        },
    );
    Ok(name)
}

struct PrivateDesktop {
    handle: HDESK,
    name: String,
}

// SAFETY: HDESK is an opaque Windows handle, and this owner only uses it through
// Windows APIs. After setup, its only handle operation is CloseDesktop, which
// reports failure if a thread in the calling process is using the handle.
unsafe impl Send for PrivateDesktop {}

impl PrivateDesktop {
    fn create(logs_base_dir: Option<&Path>) -> Result<Self> {
        let mut rng = SmallRng::from_entropy();
        let name = format!("CodexSandboxDesktop-{:x}", rng.r#gen::<u128>());
        let name_wide = to_wide(&name);
        let handle = unsafe {
            CreateDesktopW(
                name_wide.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                0,
                DESKTOP_ALL_ACCESS,
                ptr::null_mut(),
            )
        };
        if handle.is_null() {
            let err = unsafe { GetLastError() } as i32;
            logging::debug_log(
                &format!(
                    "CreateDesktopW failed for {name}: {} ({})",
                    err,
                    format_last_error(err),
                ),
                logs_base_dir,
            );
            return Err(anyhow::anyhow!("CreateDesktopW failed: {err}"));
        }

        unsafe {
            if let Err(err) = grant_desktop_access(handle, logs_base_dir) {
                let _ = CloseDesktop(handle);
                return Err(err);
            }
        }

        Ok(Self { handle, name })
    }
}

unsafe fn grant_desktop_access(handle: HDESK, logs_base_dir: Option<&Path>) -> Result<()> {
    let token = get_current_token_for_restriction()?;
    let mut logon_sid = get_logon_sid_bytes(token)?;
    CloseHandle(token);

    let entries = [EXPLICIT_ACCESS_W {
        grfAccessPermissions: DESKTOP_ALL_ACCESS,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: 0,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: logon_sid.as_mut_ptr() as *mut c_void as *mut u16,
        },
    }];

    let mut updated_dacl = ptr::null_mut();
    let set_entries_code = SetEntriesInAclW(
        entries.len() as u32,
        entries.as_ptr(),
        ptr::null_mut(),
        &mut updated_dacl,
    );
    if set_entries_code != ERROR_SUCCESS {
        logging::debug_log(
            &format!("SetEntriesInAclW failed for private desktop: {set_entries_code}"),
            logs_base_dir,
        );
        return Err(anyhow::anyhow!(
            "SetEntriesInAclW failed for private desktop: {set_entries_code}"
        ));
    }

    let set_security_code = SetSecurityInfo(
        handle,
        SE_WINDOW_OBJECT,
        DACL_SECURITY_INFORMATION,
        ptr::null_mut(),
        ptr::null_mut(),
        updated_dacl,
        ptr::null_mut(),
    );
    if !updated_dacl.is_null() {
        LocalFree(updated_dacl as HLOCAL);
    }
    if set_security_code != ERROR_SUCCESS {
        logging::debug_log(
            &format!("SetSecurityInfo failed for private desktop: {set_security_code}"),
            logs_base_dir,
        );
        return Err(anyhow::anyhow!(
            "SetSecurityInfo failed for private desktop: {set_security_code}"
        ));
    }

    Ok(())
}

impl Drop for PrivateDesktop {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_null() {
                let _ = CloseDesktop(self.handle);
            }
        }
    }
}

#[cfg(test)]
#[path = "desktop_tests.rs"]
mod tests;
