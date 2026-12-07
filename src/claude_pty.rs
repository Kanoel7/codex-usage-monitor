//! Official Claude Code `/usage` reader via native Windows ConPTY.
//!
//! Launches the unmodified `claude` CLI inside a hidden Windows Pseudo Console,
//! invokes its built-in `/usage` command (0 LLM tokens, $0.00 cost), parses the
//! rendered session (5h) and weekly (7d) quota lines, and terminates the process
//! cleanly via a kill-on-close Job Object. No OAuth tokens are read and no direct
//! requests are sent to Anthropic APIs.

use std::collections::BTreeMap;
use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::SYSTEMTIME;

use crate::diagnose;
use crate::models::{UsageData, UsageSection};
use crate::native_interop;
use crate::poller::PollError;

const PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE: usize = 0x0002_0016;
const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
const CREATE_SUSPENDED: u32 = 0x0000_0004;
const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
const STARTF_USESHOWWINDOW: u32 = 0x0000_0001;
const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
const SW_HIDE: u16 = 0;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

type RawHandle = *mut c_void;
type Hpc = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct Coord {
    x: i16,
    y: i16,
}

#[repr(C)]
struct StartupInfoW {
    cb: u32,
    lp_reserved: *mut u16,
    lp_desktop: *mut u16,
    lp_title: *mut u16,
    dw_x: u32,
    dw_y: u32,
    dw_x_size: u32,
    dw_y_size: u32,
    dw_x_count_chars: u32,
    dw_y_count_chars: u32,
    dw_fill_attribute: u32,
    dw_flags: u32,
    w_show_window: u16,
    cb_reserved2: u16,
    lp_reserved2: *mut u8,
    h_std_input: RawHandle,
    h_std_output: RawHandle,
    h_std_error: RawHandle,
}

#[repr(C)]
struct StartupInfoExW {
    startup_info: StartupInfoW,
    lp_attribute_list: *mut c_void,
}

#[repr(C)]
struct ProcessInformation {
    h_process: RawHandle,
    h_thread: RawHandle,
    dw_process_id: u32,
    dw_thread_id: u32,
}

#[repr(C)]
#[derive(Default)]
struct JobObjectBasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Default)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[derive(Default)]
struct JobObjectExtendedLimitInformation {
    basic_limit_information: JobObjectBasicLimitInformation,
    io_info: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreatePipe(
        h_read_pipe: *mut RawHandle,
        h_write_pipe: *mut RawHandle,
        lp_pipe_attributes: *const c_void,
        n_size: u32,
    ) -> i32;
    fn CreatePseudoConsole(
        size: Coord,
        h_input: RawHandle,
        h_output: RawHandle,
        dw_flags: u32,
        ph_pc: *mut Hpc,
    ) -> i32;
    fn ClosePseudoConsole(h_pc: Hpc);
    fn InitializeProcThreadAttributeList(
        lp_attribute_list: *mut c_void,
        dw_attribute_count: u32,
        dw_flags: u32,
        lp_size: *mut usize,
    ) -> i32;
    fn UpdateProcThreadAttribute(
        lp_attribute_list: *mut c_void,
        dw_flags: u32,
        attribute: usize,
        lp_value: *const c_void,
        cb_size: usize,
        lp_previous_value: *mut c_void,
        lp_return_size: *mut usize,
    ) -> i32;
    fn DeleteProcThreadAttributeList(lp_attribute_list: *mut c_void);
    fn CreateProcessW(
        lp_application_name: *const u16,
        lp_command_line: *mut u16,
        lp_process_attributes: *const c_void,
        lp_thread_attributes: *const c_void,
        b_inherit_handles: i32,
        dw_creation_flags: u32,
        lp_environment: *const c_void,
        lp_current_directory: *const u16,
        lp_startup_info: *const StartupInfoExW,
        lp_process_information: *mut ProcessInformation,
    ) -> i32;
    fn CreateJobObjectW(lp_job_attributes: *const c_void, lp_name: *const u16) -> RawHandle;
    fn SetInformationJobObject(
        h_job: RawHandle,
        job_object_information_class: u32,
        lp_job_object_information: *const c_void,
        cb_job_object_information_length: u32,
    ) -> i32;
    fn AssignProcessToJobObject(h_job: RawHandle, h_process: RawHandle) -> i32;
    fn ResumeThread(h_thread: RawHandle) -> u32;
    fn TerminateProcess(h_process: RawHandle, u_exit_code: u32) -> i32;
    fn ReadFile(
        h_file: RawHandle,
        lp_buffer: *mut u8,
        n_number_of_bytes_to_read: u32,
        lp_number_of_bytes_read: *mut u32,
        lp_overlapped: *mut c_void,
    ) -> i32;
    fn WriteFile(
        h_file: RawHandle,
        lp_buffer: *const u8,
        n_number_of_bytes_to_write: u32,
        lp_number_of_bytes_written: *mut u32,
        lp_overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(h_object: RawHandle) -> i32;
}

/// Serialize ConPTY probes so at most one hidden `claude` CLI runs at a time.
static PTY_LOCK: Mutex<()> = Mutex::new(());

const CLAUDE_PROBE_ARGS: &str = "--no-chrome --strict-mcp-config";

/// Resolve the official `claude` CLI command line for ConPTY execution.
fn resolve_claude_command_line() -> Option<String> {
    if let Some(exe) = find_native_claude_exe() {
        return Some(format!("\"{}\" {CLAUDE_PROBE_ARGS}", exe.display()));
    }
    if let Some(cmd) = find_in_path("claude.cmd") {
        if let Some(parent) = cmd.parent() {
            let native = parent
                .join("node_modules")
                .join("@anthropic-ai")
                .join("claude-code")
                .join("bin")
                .join("claude.exe");
            if native.is_file() {
                return Some(format!("\"{}\" {CLAUDE_PROBE_ARGS}", native.display()));
            }
        }
        return Some(format!(
            "cmd.exe /c \"{}\" {CLAUDE_PROBE_ARGS}",
            cmd.display()
        ));
    }
    None
}

/// Build a UTF-16 double-null-terminated Windows environment block that inherits
/// the current environment while disabling Claude Code's background auto-updater
/// and telemetry during `/usage` probes.
///
/// IMPORTANT: Do NOT set `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1` here —
/// Claude Code treats the `/usage` HTTP refresh as non-essential traffic and
/// will fail with `Showing last-known usage ... (couldn't refresh)`.
fn build_claude_env_block() -> Vec<u16> {
    let mut vars: BTreeMap<String, (OsString, OsString)> = BTreeMap::new();
    for (key, value) in std::env::vars_os() {
        let upper = key.to_string_lossy().to_ascii_uppercase();
        vars.insert(upper, (key, value));
    }
    vars.remove("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC");
    for (key, value) in [
        ("DISABLE_AUTOUPDATER", "1"),
        ("DISABLE_TELEMETRY", "1"),
        ("DISABLE_ERROR_REPORTING", "1"),
    ] {
        vars.insert(
            key.to_string(),
            (OsString::from(key), OsString::from(value)),
        );
    }

    let mut block: Vec<u16> = Vec::with_capacity(4096);
    for (_, (key, value)) in vars {
        block.extend(key.encode_wide());
        block.push(b'=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

fn find_native_claude_exe() -> Option<PathBuf> {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let npm_native = PathBuf::from(appdata)
            .join("npm")
            .join("node_modules")
            .join("@anthropic-ai")
            .join("claude-code")
            .join("bin")
            .join("claude.exe");
        if npm_native.is_file() {
            return Some(npm_native);
        }
    }
    if let Some(home) = dirs::home_dir() {
        let local_bin = home.join(".local").join("bin").join("claude.exe");
        if local_bin.is_file() {
            return Some(local_bin);
        }
    }
    if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA") {
        let programs = PathBuf::from(local_appdata)
            .join("Programs")
            .join("claude-code")
            .join("claude.exe");
        if programs.is_file() {
            return Some(programs);
        }
    }
    find_in_path("claude.exe")
}

fn find_in_path(filename: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn probe_working_dir() -> PathBuf {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let dir = PathBuf::from(appdata).join("CodexUsage").join("claude-probe");
        if std::fs::create_dir_all(&dir).is_ok() {
            return dir;
        }
    }
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// Non-secret metadata signature so auth recovery notices a fresh `claude /login`.
pub fn watch_signature() -> String {
    let cmd = resolve_claude_command_line().unwrap_or_else(|| "missing".to_string());
    let mut parts = vec![format!("claude_cli={cmd}")];
    if let Some(home) = dirs::home_dir() {
        let claude_dir = home.join(".claude");
        for file in [".credentials.json", "settings.json"] {
            let path = claude_dir.join(file);
            let meta = std::fs::metadata(&path)
                .ok()
                .map(|m| {
                    let modified = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    format!("{}@{}", m.len(), modified)
                })
                .unwrap_or_else(|| "missing".to_string());
            parts.push(format!("{file}={meta}"));
        }
    }
    parts.join("|")
}

/// Query Claude Code's built-in `/usage` screen via a hidden Windows ConPTY.
pub fn poll_usage() -> Result<UsageData, PollError> {
    let _guard = PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cmd_line = resolve_claude_command_line().ok_or_else(|| {
        diagnose::log("Claude Code CLI executable not found");
        PollError::NoCredentials
    })?;
    let cwd = probe_working_dir();
    diagnose::log(format!(
        "starting hidden ConPTY Claude `/usage` probe cmd={cmd_line} cwd={}",
        cwd.display()
    ));

    let raw_output = run_usage_in_conpty(&cmd_line, &cwd)?;
    let rendered = render_terminal_screen(&raw_output, 120, 40);
    let stripped = strip_ansi(&raw_output);
    let now_utc = SystemTime::now();
    let now_local = native_interop::system_time_to_local(now_utc).unwrap_or_default();

    let rendered_lower = rendered.to_ascii_lowercase();
    let stale_cache_notice = rendered_lower.contains("couldn't refresh")
        || rendered_lower.contains("showing last-known usage");

    if let Some(usage) = parse_usage_screen(&rendered, now_local, now_utc)
        .or_else(|| parse_usage_screen(&stripped, now_local, now_utc))
    {
        let session_expired = usage.session.resets_at.is_some_and(|r| r <= now_utc);
        if stale_cache_notice && session_expired {
            diagnose::log(
                "Claude ConPTY `/usage` returned expired cached usage (`couldn't refresh`); retrying",
            );
            return Err(PollError::RequestFailed);
        }
        return Ok(usage);
    }

    let lower = stripped.to_ascii_lowercase();
    if looks_like_auth_required(&lower) {
        diagnose::log("Claude ConPTY `/usage` reported login required");
        return Err(PollError::AuthRequired);
    }
    if lower.contains("rate limited") || lower.contains("429") {
        let delay = parse_rate_limit_delay_ms(&stripped, now_local, now_utc);
        diagnose::log(format!(
            "Claude ConPTY `/usage` reported rate limit delay_ms={delay:?}"
        ));
        return Err(PollError::RateLimited(delay));
    }
    if lower.contains("econnrefused")
        || lower.contains("enotfound")
        || lower.contains("network")
        || lower.contains("offline")
    {
        return Err(PollError::NetworkUnavailable);
    }

    diagnose::log(format!(
        "Claude ConPTY `/usage` output did not contain parseable usage (len={})",
        stripped.len()
    ));
    Err(PollError::RequestFailed)
}

fn write_all(handle: RawHandle, bytes: &[u8]) {
    let mut written = 0u32;
    unsafe {
        let _ = WriteFile(
            handle,
            bytes.as_ptr(),
            bytes.len() as u32,
            &mut written,
            std::ptr::null_mut(),
        );
    }
}

fn run_usage_in_conpty(cmd_line: &str, cwd: &PathBuf) -> Result<String, PollError> {
    let mut in_read: RawHandle = std::ptr::null_mut();
    let mut in_write: RawHandle = std::ptr::null_mut();
    let mut out_read: RawHandle = std::ptr::null_mut();
    let mut out_write: RawHandle = std::ptr::null_mut();

    unsafe {
        if CreatePipe(&mut in_read, &mut in_write, std::ptr::null(), 0) == 0 {
            return Err(PollError::RequestFailed);
        }
        if CreatePipe(&mut out_read, &mut out_write, std::ptr::null(), 0) == 0 {
            CloseHandle(in_read);
            CloseHandle(in_write);
            return Err(PollError::RequestFailed);
        }
    }

    let mut hpc: Hpc = std::ptr::null_mut();
    let hr = unsafe { CreatePseudoConsole(Coord { x: 120, y: 40 }, in_read, out_write, 0, &mut hpc) };
    if hr != 0 || hpc.is_null() {
        unsafe {
            CloseHandle(in_read);
            CloseHandle(in_write);
            CloseHandle(out_read);
            CloseHandle(out_write);
        }
        diagnose::log(format!("CreatePseudoConsole failed hr=0x{hr:08x}"));
        return Err(PollError::RequestFailed);
    }

    let mut attr_size: usize = 0;
    unsafe {
        let _ = InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attr_size);
    }
    let mut attr_buf = vec![0u8; attr_size.max(64)];
    let attr_ptr = attr_buf.as_mut_ptr() as *mut c_void;

    let attr_ok = unsafe {
        InitializeProcThreadAttributeList(attr_ptr, 1, 0, &mut attr_size) != 0
            && UpdateProcThreadAttribute(
                attr_ptr,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
                hpc as *const c_void,
                std::mem::size_of::<Hpc>(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ) != 0
    };
    if !attr_ok {
        unsafe {
            DeleteProcThreadAttributeList(attr_ptr);
            ClosePseudoConsole(hpc);
            CloseHandle(in_read);
            CloseHandle(in_write);
            CloseHandle(out_read);
            CloseHandle(out_write);
        }
        return Err(PollError::RequestFailed);
    }

    let si = StartupInfoExW {
        startup_info: StartupInfoW {
            cb: std::mem::size_of::<StartupInfoExW>() as u32,
            lp_reserved: std::ptr::null_mut(),
            lp_desktop: std::ptr::null_mut(),
            lp_title: std::ptr::null_mut(),
            dw_x: 0,
            dw_y: 0,
            dw_x_size: 0,
            dw_y_size: 0,
            dw_x_count_chars: 0,
            dw_y_count_chars: 0,
            dw_fill_attribute: 0,
            dw_flags: STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW,
            w_show_window: SW_HIDE,
            cb_reserved2: 0,
            lp_reserved2: std::ptr::null_mut(),
            h_std_input: std::ptr::null_mut(),
            h_std_output: std::ptr::null_mut(),
            h_std_error: std::ptr::null_mut(),
        },
        lp_attribute_list: attr_ptr,
    };

    let mut cmd_wide = native_interop::wide_str(cmd_line);
    let cwd_wide = native_interop::wide_str(&cwd.to_string_lossy());
    let env_block = build_claude_env_block();
    let mut pi = ProcessInformation {
        h_process: std::ptr::null_mut(),
        h_thread: std::ptr::null_mut(),
        dw_process_id: 0,
        dw_thread_id: 0,
    };

    let created = unsafe {
        CreateProcessW(
            std::ptr::null(),
            cmd_wide.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
            env_block.as_ptr() as *const c_void,
            cwd_wide.as_ptr(),
            &si,
            &mut pi,
        ) != 0
    };

    unsafe {
        DeleteProcThreadAttributeList(attr_ptr);
        CloseHandle(in_read);
        CloseHandle(out_write);
    }

    if !created {
        unsafe {
            ClosePseudoConsole(hpc);
            CloseHandle(in_write);
            CloseHandle(out_read);
        }
        diagnose::log("CreateProcessW failed for Claude ConPTY");
        return Err(PollError::RequestFailed);
    }

    // Bind suspended child to a kill-on-close Job Object BEFORE resuming it so
    // every spawned descendant belongs to the job and zero orphan processes survive.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if !job.is_null() {
        let mut info = JobObjectExtendedLimitInformation::default();
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            let _ = SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
            );
            let _ = AssignProcessToJobObject(job, pi.h_process);
        }
    }
    unsafe {
        let _ = ResumeThread(pi.h_thread);
    }

    let buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
    let reader_buf = buffer.clone();
    let out_read_addr = out_read as usize;
    let reader = std::thread::spawn(move || {
        let handle = out_read_addr as RawHandle;
        let mut chunk = [0u8; 4096];
        loop {
            let mut read = 0u32;
            let ok = unsafe {
                ReadFile(
                    handle,
                    chunk.as_mut_ptr(),
                    chunk.len() as u32,
                    &mut read,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || read == 0 {
                break;
            }
            let mut guard = reader_buf.lock().unwrap_or_else(|e| e.into_inner());
            guard.extend_from_slice(&chunk[..read as usize]);
            if guard.len() > 256_000 {
                break;
            }
        }
    });

    let start = Instant::now();
    let mut banner_seen_at: Option<Instant> = None;
    let mut trust_handled = false;
    let mut chrome_handled = false;
    let mut sent_usage_at: Option<Instant> = None;
    let mut session_seen_at: Option<Instant> = None;

    while start.elapsed() < Duration::from_secs(18) {
        std::thread::sleep(Duration::from_millis(200));
        let stripped = {
            let raw = buffer.lock().unwrap_or_else(|e| e.into_inner());
            let decoded = String::from_utf8_lossy(&raw);
            strip_ansi(&decoded)
        };
        let lower = stripped.to_ascii_lowercase();

        if looks_like_auth_required(&lower) {
            break;
        }

        if sent_usage_at.is_none() {
            if !trust_handled && looks_like_trust_dialog(&lower) {
                trust_handled = true;
                // Wait for Ink to finish mounting the prompt, then move from "No, exit" to "Yes, I trust this folder".
                std::thread::sleep(Duration::from_millis(400));
                write_all(in_write, b"\x1b[B");
                std::thread::sleep(Duration::from_millis(250));
                write_all(in_write, b"\r");
                std::thread::sleep(Duration::from_millis(800));
                continue;
            }
            if !chrome_handled && looks_like_startup_dialog(&lower) {
                chrome_handled = true;
                std::thread::sleep(Duration::from_millis(400));
                write_all(in_write, b"\r");
                std::thread::sleep(Duration::from_millis(600));
                continue;
            }

            if banner_seen_at.is_none() && stripped.contains("Claude Code v") {
                banner_seen_at = Some(Instant::now());
            }

            let prompt_ready = banner_seen_at.is_some_and(|seen| {
                (stripped.contains("Try \"") && seen.elapsed() >= Duration::from_millis(700))
                    || seen.elapsed() >= Duration::from_millis(2200)
            });

            if prompt_ready {
                write_all(in_write, b"/usage");
                std::thread::sleep(Duration::from_millis(350));
                write_all(in_write, b"\r");
                std::thread::sleep(Duration::from_millis(450));
                write_all(in_write, b"\r");
                sent_usage_at = Some(Instant::now());
            }
        } else {
            // Evaluate the live rendered 120x40 screen so we see when Ink clears
            // `Refreshing usage…` after the live HTTP response arrives.
            let screen = {
                let raw = buffer.lock().unwrap_or_else(|e| e.into_inner());
                let decoded = String::from_utf8_lossy(&raw);
                render_terminal_screen(&decoded, 120, 40)
            };
            let screen_lower = screen.to_ascii_lowercase();
            let has_session =
                screen_lower.contains("current session") && screen_lower.contains("% used");
            let has_week = screen_lower.contains("current week")
                && screen_lower.matches("% used").count() >= 2;
            let is_refreshing = screen_lower.contains("refreshing usage");
            let refresh_failed = screen_lower.contains("couldn't refresh")
                || screen_lower.contains("showing last-known usage");

            if has_session && session_seen_at.is_none() {
                session_seen_at = Some(Instant::now());
            }
            if has_session && has_week {
                // Wait until `Refreshing usage…` disappears (live HTTP update finished)
                // rather than breaking on the initial stale cached frame.
                let wait_elapsed = session_seen_at
                    .map(|t| t.elapsed())
                    .unwrap_or_default();
                if (!is_refreshing && wait_elapsed >= Duration::from_millis(600))
                    || refresh_failed
                    || wait_elapsed >= Duration::from_secs(6)
                {
                    // Give Ink one brief frame to finish printing any trailing diff.
                    std::thread::sleep(Duration::from_millis(250));
                    break;
                }
            }
            if !has_week
                && session_seen_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(4))
            {
                break;
            }
            if sent_usage_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(11)) {
                break;
            }
        }
    }

    // Order matters on Windows ConPTY: kill child + close PseudoConsole before joining reader.
    unsafe {
        CloseHandle(in_write);
        let _ = TerminateProcess(pi.h_process, 0);
        if !job.is_null() {
            CloseHandle(job);
        }
        ClosePseudoConsole(hpc);
        CloseHandle(pi.h_thread);
        CloseHandle(pi.h_process);
    }
    let _ = reader.join();
    unsafe {
        CloseHandle(out_read);
    }

    let result = {
        let raw = buffer.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&raw).into_owned()
    };
    Ok(result)
}

fn looks_like_auth_required(lower: &str) -> bool {
    lower.contains("select login method")
        || lower.contains("paste code here")
        || lower.contains("not logged in")
        || lower.contains("please run /login")
        || lower.contains("oauth token revoked")
}

fn looks_like_trust_dialog(lower: &str) -> bool {
    lower.contains("yes, i trust this folder") && lower.contains("no, exit")
}

fn looks_like_startup_dialog(lower: &str) -> bool {
    (lower.contains("trust") && lower.contains("yes, proceed"))
        || lower.contains("keep browser tools off")
}

/// Strip terminal escape sequences while keeping word boundaries intact.
/// SGR styling (`\x1b[...m`) is removed completely; cursor moves become spaces.
pub fn strip_ansi(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1B {
            if i + 1 >= bytes.len() {
                break;
            }
            match bytes[i + 1] {
                b'[' => {
                    i += 2;
                    while i < bytes.len() && !(0x40..=0x7E).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        let final_byte = bytes[i];
                        i += 1;
                        if final_byte != b'm' && !out.ends_with(' ') && !out.ends_with('\n') {
                            out.push(' ');
                        }
                    }
                }
                b']' => {
                    i += 2;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1B && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => {
                    i += 1;
                    if let Some(ch) = input[i..].chars().next() {
                        i += ch.len_utf8();
                    }
                }
            }
        } else {
            // Advance safely if an escape sequence ever ended mid-codepoint.
            while i < bytes.len() && !input.is_char_boundary(i) {
                i += 1;
            }
            let Some(ch) = input[i..].chars().next() else {
                break;
            };
            let ch_len = ch.len_utf8();
            match ch {
                '\r' => {
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
                '\n' => out.push('\n'),
                c if c.is_control() => {}
                c => out.push(c),
            }
            i += ch_len;
        }
    }
    out
}

/// Replay ConPTY ANSI output onto a `cols x rows` virtual screen buffer so
/// Ink's in-place cursor updates (e.g. `14% -> 15%` after `Refreshing usage…`)
/// overwrite the cached frame instead of being lost in a linear stream.
pub fn render_terminal_screen(input: &str, cols: usize, rows: usize) -> String {
    let mut grid = vec![vec![' '; cols]; rows];
    let mut row: usize = 0;
    let mut col: usize = 0;
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == 0x1B {
            if i + 1 >= bytes.len() {
                break;
            }
            match bytes[i + 1] {
                b'[' => {
                    i += 2;
                    let param_start = i;
                    while i < bytes.len() && !(0x40..=0x7E).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        let params_str = &input[param_start..i];
                        let cmd = bytes[i];
                        i += 1;
                        let is_private = params_str.starts_with('?')
                            || params_str.starts_with('>')
                            || params_str.starts_with('!');
                        if !is_private {
                            let nums: Vec<usize> = if params_str.is_empty() {
                                Vec::new()
                            } else {
                                params_str
                                    .split(';')
                                    .map(|p| p.parse::<usize>().unwrap_or(0))
                                    .collect()
                            };
                            let n1 = nums.first().copied().unwrap_or(0);
                            let n2 = nums.get(1).copied().unwrap_or(0);
                            match cmd {
                                b'H' | b'f' => {
                                    row = n1.saturating_sub(1).min(rows - 1);
                                    col = n2.saturating_sub(1).min(cols - 1);
                                }
                                b'A' => row = row.saturating_sub(n1.max(1)),
                                b'B' => row = (row + n1.max(1)).min(rows - 1),
                                b'C' => col = (col + n1.max(1)).min(cols - 1),
                                b'D' => col = col.saturating_sub(n1.max(1)),
                                b'G' => col = n1.saturating_sub(1).min(cols - 1),
                                b'd' => row = n1.saturating_sub(1).min(rows - 1),
                                b'J' => match n1 {
                                    0 => {
                                        for c in col..cols {
                                            grid[row][c] = ' ';
                                        }
                                        for line in grid.iter_mut().skip(row + 1) {
                                            line.fill(' ');
                                        }
                                    }
                                    1 => {
                                        for line in grid.iter_mut().take(row) {
                                            line.fill(' ');
                                        }
                                        for c in 0..=col.min(cols - 1) {
                                            grid[row][c] = ' ';
                                        }
                                    }
                                    2 | 3 => {
                                        for line in &mut grid {
                                            line.fill(' ');
                                        }
                                    }
                                    _ => {}
                                },
                                b'K' => match n1 {
                                    0 => {
                                        for c in col..cols {
                                            grid[row][c] = ' ';
                                        }
                                    }
                                    1 => {
                                        for c in 0..=col.min(cols - 1) {
                                            grid[row][c] = ' ';
                                        }
                                    }
                                    2 => grid[row].fill(' '),
                                    _ => {}
                                },
                                b'X' => {
                                    let end = (col + n1.max(1)).min(cols);
                                    for c in col..end {
                                        grid[row][c] = ' ';
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                b']' => {
                    i += 2;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1B && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => {
                    i += 1;
                    if let Some(ch) = input[i..].chars().next() {
                        i += ch.len_utf8();
                    }
                }
            }
        } else {
            while i < bytes.len() && !input.is_char_boundary(i) {
                i += 1;
            }
            let Some(ch) = input[i..].chars().next() else {
                break;
            };
            i += ch.len_utf8();
            match ch {
                '\r' => col = 0,
                '\n' => {
                    if row + 1 < rows {
                        row += 1;
                    } else {
                        grid.rotate_left(1);
                        grid[rows - 1].fill(' ');
                    }
                }
                '\x08' => col = col.saturating_sub(1),
                c if c.is_control() => {}
                c => {
                    if col >= cols {
                        col = 0;
                        if row + 1 < rows {
                            row += 1;
                        } else {
                            grid.rotate_left(1);
                            grid[rows - 1].fill(' ');
                        }
                    }
                    grid[row][col] = c;
                    col += 1;
                }
            }
        }
    }

    grid.into_iter()
        .map(|line| {
            let s: String = line.into_iter().collect();
            s.trim_end().to_string()
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Slice up to `max_bytes` from `start`, always landing on a valid UTF-8 char boundary.
fn slice_up_to_bytes(text: &str, start: usize, max_bytes: usize) -> &str {
    let mut end = text.len().min(start.saturating_add(max_bytes));
    while end > start && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[start..end]
}

/// Maximum plausible time until reset for a 5-hour session window (5h + 1h clock/DST margin).
const MAX_SESSION_ROLLOVER_HORIZON: Duration = Duration::from_secs(6 * 3600);

fn parse_usage_screen(
    text: &str,
    now_local: SYSTEMTIME,
    now_utc: SystemTime,
) -> Option<UsageData> {
    let lower = text.to_ascii_lowercase();
    let session_idx = lower.rfind("current session")?;
    let week_idx = lower[session_idx..]
        .find("current week")
        .map(|offset| session_idx + offset);

    let session_slice = match week_idx {
        Some(end) => &text[session_idx..end],
        None => slice_up_to_bytes(text, session_idx, 240),
    };
    let session = parse_usage_section(
        session_slice,
        now_local,
        now_utc,
        Some(MAX_SESSION_ROLLOVER_HORIZON),
    )?;

    let weekly = match week_idx {
        Some(start) => {
            let week_slice = slice_up_to_bytes(text, start, 260);
            parse_usage_section(week_slice, now_local, now_utc, None).unwrap_or_default()
        }
        None => UsageSection::default(),
    };

    Some(UsageData { session, weekly })
}

fn parse_usage_section(
    slice: &str,
    now_local: SYSTEMTIME,
    now_utc: SystemTime,
    max_time_only_rollover: Option<Duration>,
) -> Option<UsageSection> {
    let percentage = parse_used_percentage(slice)?;
    let resets_at = parse_resets_field(slice, now_local, now_utc, max_time_only_rollover);
    Some(UsageSection {
        percentage,
        resets_at,
    })
}

fn parse_used_percentage(slice: &str) -> Option<f64> {
    let lower = slice.to_ascii_lowercase();
    let idx = lower.find("% used")?;
    let before = slice[..idx].trim_end();
    let num_start = before
        .char_indices()
        .rev()
        .find(|&(_, c)| !c.is_ascii_digit() && c != '.')
        .map(|(pos, c)| pos + c.len_utf8())
        .unwrap_or(0);
    let value: f64 = before[num_start..].parse().ok()?;
    Some(value.clamp(0.0, 100.0))
}

fn parse_resets_field(
    slice: &str,
    now_local: SYSTEMTIME,
    now_utc: SystemTime,
    max_time_only_rollover: Option<Duration>,
) -> Option<SystemTime> {
    let lower = slice.to_ascii_lowercase();
    let idx = lower.find("resets ")?;
    let after = slice[idx + "resets ".len()..].trim_start();
    parse_reset_expression_with_horizon(after, now_local, now_utc, max_time_only_rollover)
}

fn parse_rate_limit_delay_ms(
    text: &str,
    now_local: SYSTEMTIME,
    now_utc: SystemTime,
) -> Option<u32> {
    let lower = text.to_ascii_lowercase();
    let idx = lower.rfind("rate limited until ")?;
    let after = text[idx + "rate limited until ".len()..].trim_start();
    let target = parse_reset_expression(after, now_local, now_utc)?;
    let delay = target.duration_since(now_utc).ok()?;
    Some(delay.as_millis().clamp(15_000, 3_600_000) as u32)
}

/// Parse Claude Code reset expressions such as:
/// - `8pm (Europe/Budapest)`
/// - `11:30am (Europe/Budapest)`
/// - `Dec 12, 10pm (Europe/Budapest)`
/// - `Dec 12 at 10:30pm`
/// - `Dec 12, 2026, 10pm`
/// - `in 2h 15m`
fn parse_reset_expression(
    raw: &str,
    now_local: SYSTEMTIME,
    now_utc: SystemTime,
) -> Option<SystemTime> {
    parse_reset_expression_with_horizon(raw, now_local, now_utc, None)
}

fn parse_reset_expression_with_horizon(
    raw: &str,
    now_local: SYSTEMTIME,
    now_utc: SystemTime,
    max_time_only_rollover: Option<Duration>,
) -> Option<SystemTime> {
    // Stop at timezone parenthetical, newline, or next sentence marker.
    let head = raw
        .split(['(', '\n', '\r', ')'])
        .next()
        .unwrap_or(raw)
        .trim();
    if head.is_empty() {
        return None;
    }

    if let Some(rest) = head.strip_prefix("in ").or_else(|| head.strip_prefix("In ")) {
        if let Some(duration) = parse_relative_duration(rest) {
            return now_utc.checked_add(duration);
        }
    }

    let cleaned = head.replace(" at ", " ").replace(',', " ");
    let tokens: Vec<&str> = cleaned.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }

    // Case 1: time only (e.g. "8pm" or "16:03")
    if let Some((hour, minute)) = parse_clock_time(tokens[0]) {
        return local_time_next_occurrence(
            now_local,
            now_utc,
            hour,
            minute,
            max_time_only_rollover,
        );
    }

    // Case 2: Month Day [Year] Time (e.g. "Dec 12 10pm" or "Dec 12 2026 10:30pm")
    if tokens.len() >= 3 {
        if let Some(month) = parse_month_name(tokens[0]) {
            let day: u16 = tokens[1].trim_end_matches([',', '.']).parse().ok()?;
            let (year, time_token) = if tokens.len() >= 4 {
                if let Ok(explicit_year) = tokens[2].parse::<u16>() {
                    (Some(explicit_year), tokens[3])
                } else {
                    (None, tokens[2])
                }
            } else {
                (None, tokens[2])
            };
            let (hour, minute) = parse_clock_time(time_token)?;
            let candidate_year = year.unwrap_or(now_local.wYear);
            let mut candidate = native_interop::local_system_time_to_utc(SYSTEMTIME {
                wYear: candidate_year,
                wMonth: month,
                wDay: day,
                wHour: hour,
                wMinute: minute,
                wSecond: 0,
                wMilliseconds: 0,
                wDayOfWeek: 0,
            })?;
            // Handle year wraparound (e.g. in late December seeing "Jan 2, 10pm").
            if year.is_none()
                && now_utc
                    .duration_since(candidate)
                    .is_ok_and(|past| past > Duration::from_secs(24 * 3600))
            {
                if let Some(next_year) = native_interop::local_system_time_to_utc(SYSTEMTIME {
                    wYear: candidate_year + 1,
                    wMonth: month,
                    wDay: day,
                    wHour: hour,
                    wMinute: minute,
                    wSecond: 0,
                    wMilliseconds: 0,
                    wDayOfWeek: 0,
                }) {
                    candidate = next_year;
                }
            }
            return Some(candidate);
        }
    }

    None
}

fn local_time_next_occurrence(
    now_local: SYSTEMTIME,
    now_utc: SystemTime,
    hour: u16,
    minute: u16,
    max_rollover_horizon: Option<Duration>,
) -> Option<SystemTime> {
    let today = native_interop::local_system_time_to_utc(SYSTEMTIME {
        wYear: now_local.wYear,
        wMonth: now_local.wMonth,
        wDay: now_local.wDay,
        wHour: hour,
        wMinute: minute,
        wSecond: 0,
        wMilliseconds: 0,
        wDayOfWeek: 0,
    })?;
    if today <= now_utc {
        let tomorrow = today.checked_add(Duration::from_secs(24 * 3600))?;
        if let Some(limit) = max_rollover_horizon {
            // For a 5-hour session window, an expired reset (e.g. `2pm` at `14:47`)
            // must NOT roll forward +24h into an impossible `23h` countdown.
            if tomorrow.duration_since(now_utc).is_ok_and(|d| d > limit) {
                return Some(today);
            }
        }
        Some(tomorrow)
    } else {
        Some(today)
    }
}

fn parse_clock_time(token: &str) -> Option<(u16, u16)> {
    let lower = token.trim().to_ascii_lowercase();
    let (digits, is_pm, has_meridiem) = if let Some(s) = lower.strip_suffix("am") {
        (s, false, true)
    } else if let Some(s) = lower.strip_suffix("pm") {
        (s, true, true)
    } else {
        (lower.as_str(), false, false)
    };

    let (raw_hour, minute) = match digits.split_once(':') {
        Some((h, m)) => (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?),
        None if has_meridiem => (digits.parse::<u16>().ok()?, 0),
        None => return None,
    };
    if minute >= 60 {
        return None;
    }

    let hour = if has_meridiem {
        if raw_hour == 0 || raw_hour > 12 {
            return None;
        }
        match (raw_hour, is_pm) {
            (12, false) => 0,
            (12, true) => 12,
            (h, false) => h,
            (h, true) => h + 12,
        }
    } else {
        if raw_hour >= 24 {
            return None;
        }
        raw_hour
    };
    Some((hour, minute))
}

fn parse_month_name(token: &str) -> Option<u16> {
    match token.trim_end_matches('.').to_ascii_lowercase().as_str() {
        "jan" | "january" => Some(1),
        "feb" | "february" => Some(2),
        "mar" | "march" => Some(3),
        "apr" | "april" => Some(4),
        "may" => Some(5),
        "jun" | "june" => Some(6),
        "jul" | "july" => Some(7),
        "aug" | "august" => Some(8),
        "sep" | "sept" | "september" => Some(9),
        "oct" | "october" => Some(10),
        "nov" | "november" => Some(11),
        "dec" | "december" => Some(12),
        _ => None,
    }
}

fn parse_relative_duration(text: &str) -> Option<Duration> {
    let mut total_secs = 0u64;
    let mut matched = false;
    for token in text.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        let (num_str, multiplier) = if let Some(s) = lower.strip_suffix('d') {
            (s, 86_400)
        } else if let Some(s) = lower.strip_suffix('h') {
            (s, 3_600)
        } else if let Some(s) = lower.strip_suffix('m') {
            (s, 60)
        } else if let Some(s) = lower.strip_suffix('s') {
            (s, 1)
        } else {
            break;
        };
        let value: u64 = num_str.parse().ok()?;
        total_secs = total_secs.saturating_add(value.saturating_mul(multiplier));
        matched = true;
    }
    matched.then(|| Duration::from_secs(total_secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_local(year: u16, month: u16, day: u16, hour: u16, minute: u16) -> SYSTEMTIME {
        SYSTEMTIME {
            wYear: year,
            wMonth: month,
            wDay: day,
            wHour: hour,
            wMinute: minute,
            wSecond: 0,
            wMilliseconds: 0,
            wDayOfWeek: 0,
        }
    }

    #[test]
    fn strip_ansi_preserves_words_across_sgr_and_cursor_moves() {
        let raw = "\x1b[32mCurrent\x1b[0m\x1b[1Csession\x1b[2C\x1b[1m25%\x1b[0m used\x1b[1CResets 8pm";
        let stripped = strip_ansi(raw);
        assert_eq!(stripped, "Current session 25% used Resets 8pm");
    }

    #[test]
    fn parses_real_claude_usage_panel_for_session_and_weekly() {
        let screen = "Settings Status Config Usage Stats\n\
            Current session  25% used Resets 8pm (Europe/Budapest)\n\
            Current week (all models)  27% used Resets Dec 12, 10pm (Europe/Budapest)\n\
            Esc to close";
        let now_local = sample_local(2026, 12, 6, 15, 55);
        let now_utc = native_interop::local_system_time_to_utc(now_local).unwrap();

        let usage = parse_usage_screen(screen, now_local, now_utc).expect("should parse usage");
        assert_eq!(usage.session.percentage, 25.0);
        assert_eq!(usage.weekly.percentage, 27.0);

        let expected_session =
            native_interop::local_system_time_to_utc(sample_local(2026, 12, 6, 20, 0)).unwrap();
        let expected_weekly =
            native_interop::local_system_time_to_utc(sample_local(2026, 12, 12, 22, 0)).unwrap();
        assert_eq!(usage.session.resets_at, Some(expected_session));
        assert_eq!(usage.weekly.resets_at, Some(expected_weekly));
    }

    #[test]
    fn time_only_reset_rolls_over_to_next_day_when_already_passed() {
        let now_local = sample_local(2026, 12, 6, 22, 15);
        let now_utc = native_interop::local_system_time_to_utc(now_local).unwrap();
        let parsed = parse_reset_expression("2am (Europe/Budapest)", now_local, now_utc).unwrap();
        let expected =
            native_interop::local_system_time_to_utc(sample_local(2026, 12, 7, 2, 0)).unwrap();
        assert_eq!(parsed, expected);
    }

    #[test]
    fn parses_rate_limit_until_delay() {
        let now_local = sample_local(2026, 12, 6, 15, 55);
        let now_utc = native_interop::local_system_time_to_utc(now_local).unwrap();
        let delay = parse_rate_limit_delay_ms(
            "Per-model breakdown unavailable (rate limited until 4:03pm)",
            now_local,
            now_utc,
        )
        .unwrap();
        assert_eq!(delay, 8 * 60 * 1000);
    }

    #[test]
    fn parser_and_ansi_stripper_never_panic_on_multibyte_utf8_boundaries() {
        let now_local = sample_local(2026, 12, 6, 17, 40);
        let now_utc = native_interop::local_system_time_to_utc(now_local).unwrap();

        // Exercise every alignment around the 240/260-byte slice boundaries with 3-byte UTF-8 chars,
        // and also place a 3-byte bar glyph directly adjacent to the percentage digits.
        for pad in 0..12 {
            let filler = "a".repeat(pad);
            let screen = format!(
                "Current session █████████████▌26% used Resets 8pm (Europe/Budapest) \
                 Current week (all models) {filler}█████████████▌27% used Resets Dec 12, 10pm (Europe/Budapest) \
                 What's contributing to your usage? Approximate · sessions on this computer only · \
                 Scanning local sessions… Refreshing usage… ←/→ to switch · Esc to close"
            );
            let usage = parse_usage_screen(&screen, now_local, now_utc)
                .expect("multibyte UTF-8 screen should parse without panicking");
            assert_eq!(usage.session.percentage, 26.0);
            assert_eq!(usage.weekly.percentage, 27.0);
        }

        // Session-only output with 3-byte UTF-8 characters spanning byte offset 240.
        for pad in 0..12 {
            let session_only = format!(
                "Current session {}█████████████▌ 15% used Resets 8pm {}",
                "x".repeat(pad),
                "←→…·█".repeat(40)
            );
            let usage = parse_usage_screen(&session_only, now_local, now_utc)
                .expect("session-only UTF-8 screen should parse without panicking");
            assert_eq!(usage.session.percentage, 15.0);
        }

        // Malformed ESC immediately followed by a multi-byte UTF-8 glyph.
        assert_eq!(strip_ansi("\x1b█ok"), "ok");
    }

    #[test]
    fn expired_session_reset_never_rolls_to_23_hours() {
        // Stale cache shows "Resets 2pm" at 14:47 (47 minutes past reset).
        // Must stay at today 14:00 (expired), NOT roll forward to tomorrow 14:00 (+23h13m).
        let now_local = sample_local(2026, 12, 7, 14, 47);
        let now_utc = native_interop::local_system_time_to_utc(now_local).unwrap();
        let screen = "Current session ██████████████████ 90% used Resets 2pm (Europe/Budapest) \
                      Current week (all models) ██████████ 55% used Resets Dec 12, 10pm (Europe/Budapest)";
        let usage = parse_usage_screen(screen, now_local, now_utc).unwrap();
        let expected_expired =
            native_interop::local_system_time_to_utc(sample_local(2026, 12, 7, 14, 0)).unwrap();
        assert_eq!(usage.session.resets_at, Some(expected_expired));

        // Midnight wraparound within 5h (22:15 -> Resets 2am tomorrow = +3h45m) still works!
        let night_local = sample_local(2026, 12, 6, 22, 15);
        let night_utc = native_interop::local_system_time_to_utc(night_local).unwrap();
        let night_screen = "Current session ████ 20% used Resets 2am (Europe/Budapest)";
        let night_usage = parse_usage_screen(night_screen, night_local, night_utc).unwrap();
        let expected_tomorrow =
            native_interop::local_system_time_to_utc(sample_local(2026, 12, 7, 2, 0)).unwrap();
        assert_eq!(night_usage.session.resets_at, Some(expected_tomorrow));
    }

    #[test]
    fn terminal_screen_renderer_applies_ink_inplace_usage_updates() {
        // Frame 1: cached 14% used, then Ink moves cursor up & overwrites digits to 15% used.
        let raw = "\x1b[1;1HCurrent session 14% used Resets 7pm (Europe/Budapest)\
                   \x1b[2;1HCurrent week (all models) 54% used Resets Dec 12, 10pm (Europe/Budapest)\
                   \x1b[3;1HRefreshing usage…\
                   \x1b[1;18H5\x1b[2;28H5\x1b[3;1H\x1b[2K←/→ to switch · Esc to close";
        let rendered = render_terminal_screen(raw, 120, 40);
        let now_local = sample_local(2026, 12, 7, 14, 47);
        let now_utc = native_interop::local_system_time_to_utc(now_local).unwrap();
        let usage = parse_usage_screen(&rendered, now_local, now_utc).unwrap();
        assert_eq!(usage.session.percentage, 15.0);
        assert_eq!(usage.weekly.percentage, 55.0);
        assert!(!rendered.to_ascii_lowercase().contains("refreshing usage"));
    }

    #[test]
    fn claude_env_block_is_double_null_terminated_and_keeps_usage_refresh_enabled() {
        let block = build_claude_env_block();
        assert!(block.len() >= 2);
        assert_eq!(block[block.len() - 1], 0);
        assert_eq!(block[block.len() - 2], 0);

        let entries: Vec<String> = block[..block.len() - 1]
            .split(|&unit| unit == 0)
            .filter(|slice| !slice.is_empty())
            .map(String::from_utf16_lossy)
            .collect();
        assert!(entries.iter().any(|e| e == "DISABLE_AUTOUPDATER=1"));
        assert!(!entries
            .iter()
            .any(|e| e.starts_with("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=")));
    }

    #[test]
    #[ignore = "live ConPTY smoke test against installed claude.exe"]
    fn live_conpty_claude_usage_smoke() {
        let cmd_line = resolve_claude_command_line().unwrap();
        let cwd = probe_working_dir();
        let raw = run_usage_in_conpty(&cmd_line, &cwd).unwrap();
        let rendered = render_terminal_screen(&raw, 120, 40);
        println!("RENDERED (len={}):\n{}", rendered.len(), rendered);
        let lower = rendered.to_ascii_lowercase();
        assert!(
            !lower.contains("couldn't refresh"),
            "live /usage must refresh from server instead of failing with couldn't refresh"
        );
        let now_utc = SystemTime::now();
        let now_local = native_interop::system_time_to_local(now_utc).unwrap_or_default();
        let usage = parse_usage_screen(&rendered, now_local, now_utc)
            .expect("live Claude ConPTY /usage should parse");
        println!("LIVE CLAUDE USAGE: {usage:?}");
        assert!(usage.session.percentage >= 0.0 && usage.session.percentage <= 100.0);
        assert!(usage.weekly.percentage >= 0.0 && usage.weekly.percentage <= 100.0);
    }
}
