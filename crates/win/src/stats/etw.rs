//! Frame rates without touching any game: a real-time ETW session that listens for the
//! present events DirectX and the graphics kernel already write (as PresentMon does). Nothing
//! is injected into another process, so anti-cheat has nothing to object to.
//!
//! Starting a session needs admin or membership of the Performance Log Users group; without
//! either, [`Presents::start`] gives [`StartError::NeedsPermission`].

use nookery_core::stats::PresentLog;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, ERROR_WMI_INSTANCE_NOT_FOUND,
};
use windows_sys::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
    EVENT_HEADER_FLAG_32_BIT_HEADER, EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW,
    EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE, EnableTraceEx2, OpenTraceW,
    PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, PROCESSTRACE_HANDLE,
    ProcessTrace, StartTraceW, TRACE_LEVEL_INFORMATION, WNODE_FLAG_TRACED_GUID,
};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::core::GUID;

const SESSION: &str = "Nookery Stats";

/// Microsoft-Windows-DXGI: Direct3D 10, 11 and 12 (and Vulkan or OpenGL presented through a
/// DXGI swap chain). `Present_Start` is event 42; its first field is the swap chain.
const DXGI: GUID = GUID::from_u128(0xCA11C036_0102_4A2D_A6AD_F03CFED5D3C9);
const DXGI_PRESENT_START: u16 = 42;
/// Microsoft-Windows-D3D9: older games. `Present_Start` is event 1; its first field is the
/// swap chain.
const D3D9: GUID = GUID::from_u128(0x783ACA0A_790E_4D7F_8451_AA850511C6B9);
const D3D9_PRESENT_START: u16 = 1;
/// Microsoft-Windows-DxgKrnl, its Present keyword: every API, Vulkan and OpenGL included,
/// once the frame reaches the graphics kernel. Used for a process with no DXGI or D3D9
/// presents.
const DXGKRNL: GUID = GUID::from_u128(0x802EC45A_1E99_4B83_9920_87C98277BA9D);
const DXGKRNL_PRESENT_KEYWORD: u64 = 0x0800_0000;
/// DxgKrnl's per-present events: Blit (166), Flip (168), PresentHistory_Start (171),
/// Present_Info (184), PresentHistoryDetailed_Start (215). An app's present can log more than
/// one of them, so each counts on its own and the busiest stands for the process.
const DXGKRNL_PRESENTS: [u16; 5] = [166, 168, 171, 184, 215];
/// The API providers' Events and Analytic keywords.
const API_KEYWORDS: u64 = 0x8000_0000_0000_0002;

/// Marks a DxgKrnl "chain" (an event id standing in for a swap chain) apart from a real one.
const KERNEL_CHAIN: u64 = 0xD000_0000_0000_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartError {
    /// This account may not start an event session: it needs admin or Performance Log Users.
    NeedsPermission,
    /// Any other failure, with Windows' error code.
    Failed(u32),
}

#[derive(Default)]
struct Logs {
    /// DXGI and D3D9 presents, by process and swap chain.
    api: PresentLog,
    /// DxgKrnl presents, by process and event id.
    kernel: PresentLog,
    /// Every event seen, by (pid, provider tag, event id): for `--stats-probe`.
    tally: Option<std::collections::HashMap<(u32, char, u16), u32>>,
}

struct Shared {
    logs: Mutex<Logs>,
    /// Ticks a second of the clock event times use (QPC).
    freq: f64,
}

/// A running present counter. Dropping it stops the session.
pub struct Presents {
    shared: Arc<Shared>,
    control: CONTROLTRACE_HANDLE,
    trace: PROCESSTRACE_HANDLE,
    thread: Option<JoinHandle<()>>,
}

fn same(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// `EVENT_TRACE_PROPERTIES` with room after it for the session's name, 8-byte aligned.
fn properties() -> Vec<u64> {
    let name_bytes = (SESSION.len() + 1) * 2;
    let total = size_of::<EVENT_TRACE_PROPERTIES>() + name_bytes;
    let mut buf = vec![0u64; total.div_ceil(8)];
    let p = buf.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>();
    // SAFETY: the buffer is zeroed, aligned and larger than the struct.
    unsafe {
        (*p).Wnode.BufferSize = (buf.len() * 8) as u32;
        (*p).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        (*p).Wnode.ClientContext = 1; // QPC timestamps
        (*p).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        (*p).FlushTimer = 1;
        (*p).LoggerNameOffset = size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    }
    buf
}

/// The QPC clock now, in seconds: the clock present times are on.
pub fn now_secs() -> f64 {
    let (mut t, mut f) = (0i64, 0i64);
    // SAFETY: plain out-parameters.
    unsafe {
        QueryPerformanceCounter(&mut t);
        QueryPerformanceFrequency(&mut f);
    }
    t as f64 / f.max(1) as f64
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    // SAFETY: ETW hands a valid record for the call; UserContext is the `Shared` the trace
    // was opened with, kept alive until ProcessTrace has returned.
    unsafe {
        let r = &*record;
        let shared = &*(r.UserContext as *const Shared);
        let h = &r.EventHeader;
        let id = h.EventDescriptor.Id;
        let pid = h.ProcessId;
        let t = h.TimeStamp as f64 / shared.freq;
        let provider = h.ProviderId;
        let first_pointer = || -> u64 {
            let len = usize::from(r.UserDataLength);
            if u32::from(h.Flags) & EVENT_HEADER_FLAG_32_BIT_HEADER != 0 {
                if len >= 4 {
                    return u64::from(r.UserData.cast::<u32>().read_unaligned());
                }
            } else if len >= 8 {
                return r.UserData.cast::<u64>().read_unaligned();
            }
            0
        };
        let Ok(mut logs) = shared.logs.lock() else {
            return;
        };
        let tag = if same(&provider, &DXGI) {
            'x'
        } else if same(&provider, &D3D9) {
            '9'
        } else {
            'k'
        };
        if let Some(tally) = logs.tally.as_mut() {
            *tally.entry((pid, tag, id)).or_default() += 1;
        }
        match tag {
            'x' if id == DXGI_PRESENT_START => logs.api.push(pid, first_pointer(), t),
            '9' if id == D3D9_PRESENT_START => logs.api.push(pid, first_pointer(), t),
            'k' if DXGKRNL_PRESENTS.contains(&id) => {
                logs.kernel.push(pid, KERNEL_CHAIN | u64::from(id), t)
            }
            _ => {}
        }
    }
}

impl Presents {
    /// Starts the session and its reading thread. `probe` keeps a count of every event.
    pub fn start(probe: bool) -> Result<Presents, StartError> {
        let mut freq = 0i64;
        // SAFETY: plain out-parameter.
        unsafe { QueryPerformanceFrequency(&mut freq) };
        let shared = Arc::new(Shared {
            logs: Mutex::new(Logs {
                tally: probe.then(Default::default),
                ..Logs::default()
            }),
            freq: freq.max(1) as f64,
        });
        let name = wide(SESSION);
        let mut control = CONTROLTRACE_HANDLE::default();
        // SAFETY: the properties buffer and name outlive each call.
        unsafe {
            let mut props = properties();
            let mut err = StartTraceW(&mut control, name.as_ptr(), props.as_mut_ptr().cast());
            if err == ERROR_ALREADY_EXISTS {
                // Left over from a copy that didn't stop its session: stop it and start ours.
                let mut stop = properties();
                ControlTraceW(
                    CONTROLTRACE_HANDLE::default(),
                    name.as_ptr(),
                    stop.as_mut_ptr().cast(),
                    EVENT_TRACE_CONTROL_STOP,
                );
                props = properties();
                err = StartTraceW(&mut control, name.as_ptr(), props.as_mut_ptr().cast());
            }
            match err {
                ERROR_SUCCESS => {}
                ERROR_ACCESS_DENIED => return Err(StartError::NeedsPermission),
                e => return Err(StartError::Failed(e)),
            }
            let enable = |guid: &GUID, keywords: u64| {
                EnableTraceEx2(
                    control,
                    guid,
                    EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                    TRACE_LEVEL_INFORMATION as u8,
                    keywords,
                    0,
                    0,
                    std::ptr::null(),
                )
            };
            let results = [
                enable(&DXGI, API_KEYWORDS),
                enable(&D3D9, API_KEYWORDS),
                enable(&DXGKRNL, DXGKRNL_PRESENT_KEYWORD),
            ];
            if let Some(&e) = results.iter().find(|&&e| e != ERROR_SUCCESS) {
                stop_session();
                return Err(if e == ERROR_ACCESS_DENIED {
                    StartError::NeedsPermission
                } else {
                    StartError::Failed(e)
                });
            }

            let mut name_buf = wide(SESSION);
            let mut logfile: EVENT_TRACE_LOGFILEW = std::mem::zeroed();
            logfile.LoggerName = name_buf.as_mut_ptr();
            logfile.Anonymous1.ProcessTraceMode =
                PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
            logfile.Anonymous2.EventRecordCallback = Some(on_event);
            logfile.Context = Arc::as_ptr(&shared) as *mut c_void;
            let trace = OpenTraceW(&mut logfile);
            if trace.Value == u64::MAX || trace.Value == 0xFFFF_FFFF {
                let e = windows_sys::Win32::Foundation::GetLastError();
                stop_session();
                return Err(StartError::Failed(e));
            }
            let keep = shared.clone();
            let thread = std::thread::Builder::new()
                .name("stats-etw".into())
                .spawn(move || {
                    let handles = [trace];
                    ProcessTrace(handles.as_ptr(), 1, std::ptr::null(), std::ptr::null());
                    drop(keep);
                })
                .map_err(|_| {
                    stop_session();
                    StartError::Failed(0)
                })?;
            Ok(Presents {
                shared,
                control,
                trace,
                thread: Some(thread),
            })
        }
    }

    /// The frame rate and 1% low of process `pid` at `now` (see [`now_secs`]): its busiest
    /// DXGI or D3D9 swap chain, or, with none, its busiest kernel present event.
    pub fn rate(&self, pid: u32, now: f64) -> Option<(f64, Option<f64>)> {
        let mut logs = self.shared.logs.lock().ok()?;
        logs.api.prune(now);
        logs.kernel.prune(now);
        let w = logs
            .api
            .for_process(pid, now)
            .or_else(|| logs.kernel.for_process(pid, now))?;
        Some((w.fps(now)?, w.low_1pct(now)))
    }

    /// Every event seen since the last call, by (pid, provider, event id), busiest first.
    /// Only with `probe`.
    pub fn take_tally(&self) -> Vec<((u32, char, u16), u32)> {
        let Ok(mut logs) = self.shared.logs.lock() else {
            return Vec::new();
        };
        let mut v: Vec<_> = logs
            .tally
            .as_mut()
            .map(|t| t.drain().collect())
            .unwrap_or_default();
        v.sort_by_key(|e| std::cmp::Reverse(e.1));
        v
    }
}

fn stop_session() {
    let name = wide(SESSION);
    let mut props = properties();
    // SAFETY: buffers live for the call.
    let e = unsafe {
        ControlTraceW(
            CONTROLTRACE_HANDLE::default(),
            name.as_ptr(),
            props.as_mut_ptr().cast(),
            EVENT_TRACE_CONTROL_STOP,
        )
    };
    let _ = e == ERROR_WMI_INSTANCE_NOT_FOUND;
}

impl Drop for Presents {
    fn drop(&mut self) {
        let _ = self.control;
        stop_session();
        // SAFETY: the handle came from OpenTraceW.
        unsafe { CloseTrace(self.trace) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
