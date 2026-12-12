//! What the browser is using and the engine controls that rein it in: memory and processor time of Pelagic's
//! processes, a processor cap for the web engine, and per-tab switches (memory target, pause, sound).

/// What a process is using.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    /// Private working set in bytes: the "Memory" column of Task Manager.
    pub memory: u64,
    /// Processor cycles its threads have run for since it started. (Windows' "processor time" totals are sampled at
    /// clock ticks and can come out at less than half of what really ran.)
    pub cycles: u64,
}

/// What "Delete browsing data" takes out of the web engine (the app's own history and lists are the app's to clear).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Wipe {
    /// Cookies and the other data sites keep (local storage, databases, service workers).
    pub site_data: bool,
    /// Cached images and files.
    pub cache: bool,
    /// The engine's own record of pages visited and files downloaded.
    pub history: bool,
}

#[cfg(windows)]
pub use windows_engine::*;

#[cfg(windows)]
mod windows_engine {
    use super::{Usage, Wipe};
    use std::collections::HashMap;
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{ClearBrowsingDataCompletedHandler, GetProcessExtendedInfosCompletedHandler, TrySuspendCompletedHandler};
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
        JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectCpuRateControlInformation, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows::Win32::System::SystemInformation::{GetTickCount, GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, GetCurrentProcess, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_TERMINATE,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOTOWNER, GetAncestor, GetForegroundWindow};
    use windows::core::{BOOL, Interface, PCWSTR};
    use wry::{MemoryUsageLevel, WebView, WebViewExtWindows};

    struct Process(HANDLE);

    impl Process {
        fn open(pid: u32, rights: PROCESS_ACCESS_RIGHTS) -> Option<Process> {
            unsafe { OpenProcess(rights, false, pid) }.ok().map(Process)
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    windows::core::link!("ntdll.dll" "system" fn NtQuerySystemInformation(class: i32, info: *mut u8, length: u32, needed: *mut u32) -> i32);

    /// What each of `pids` is using right now.
    pub fn usage_of(pids: &[u32]) -> HashMap<u32, Usage> {
        let mut all = every_process();
        all.retain(|pid, _| pids.contains(pid));
        all
    }

    /// What every process is using right now, the idle one (0) included, so their cycles add up to the whole processor.
    /// Read from the system's process list, which has the figure Task Manager shows as "Memory" (the private working
    /// set) on every version of Windows.
    pub fn every_process() -> HashMap<u32, Usage> {
        const SYSTEM_PROCESS_INFORMATION: i32 = 5;
        const TOO_SMALL: i32 = 0xC000_0004_u32 as i32;
        let mut buffer = vec![0u64; 128 * 1024]; // 1 MB, aligned for the records
        loop {
            let mut needed = 0;
            let size = (buffer.len() * 8) as u32;
            let status = unsafe {
                NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, buffer.as_mut_ptr().cast(), size, &mut needed)
            };
            if status == TOO_SMALL && size < 64 << 20 {
                buffer.resize((needed.max(size) as usize + (256 << 10)) / 8, 0);
                continue;
            }
            if status < 0 {
                return HashMap::new();
            }
            let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), buffer.len() * 8) };
            return read_process_list(bytes);
        }
    }

    /// Walks the records of SystemProcessInformation (SYSTEM_PROCESS_INFORMATION in the Windows headers).
    fn read_process_list(bytes: &[u8]) -> HashMap<u32, Usage> {
        const PRIVATE_WORKING_SET: usize = 8;
        const CYCLE_TIME: usize = 24;
        // after three times, the name (a UNICODE_STRING of two pointer sizes) and the base priority
        const PROCESS_ID: usize = 56 + 3 * size_of::<usize>();
        let number = |at: usize| bytes.get(at..at + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap_or_default()));
        let mut out = HashMap::new();
        let mut at = 0;
        loop {
            let (Some(first), Some(memory), Some(cycles), Some(pid)) =
                (number(at), number(at + PRIVATE_WORKING_SET), number(at + CYCLE_TIME), number(at + PROCESS_ID))
            else {
                break;
            };
            out.insert(pid as u32, Usage { memory, cycles });
            let next = first as u32 as usize; // the first field: how far to the next record
            if next == 0 {
                break;
            }
            at += next;
        }
        out
    }

    /// Whether this window (or a dialog it owns) is the one in front.
    pub fn in_front(window: &tao::window::Window) -> bool {
        use tao::platform::windows::WindowExtWindows;
        let front = unsafe { GetForegroundWindow() };
        !front.is_invalid() && unsafe { GetAncestor(front, GA_ROOTOWNER) }.0 as isize == window.hwnd() as isize
    }

    /// How long since anyone last touched the keyboard or mouse.
    pub fn away() -> std::time::Duration {
        let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        if !unsafe { GetLastInputInfo(&mut last) }.as_bool() {
            return std::time::Duration::ZERO;
        }
        // (both count milliseconds since Windows started, and wrap around together)
        std::time::Duration::from_millis(u64::from(unsafe { GetTickCount() }.wrapping_sub(last.dwTime)))
    }

    /// The computer's memory, in bytes.
    pub fn total_memory() -> u64 {
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() { m.ullTotalPhys } else { 0 }
    }

    /// The web engine's processes (main, pages, graphics and helpers) for this profile.
    pub fn web_processes(view: &WebView) -> Vec<u32> {
        let list = || -> windows::core::Result<Vec<u32>> {
            let env: ICoreWebView2Environment8 = view.environment().cast()?;
            unsafe {
                let infos = env.GetProcessInfos()?;
                let mut n = 0;
                infos.Count(&mut n)?;
                let mut out = Vec::with_capacity(n as usize);
                for i in 0..n {
                    let mut pid = 0;
                    infos.GetValueAtIndex(i)?.ProcessId(&mut pid)?;
                    out.push(pid as u32);
                }
                Ok(out)
            }
        };
        list().unwrap_or_default()
    }

    /// Ends one of the web engine's processes (a stuck page's, found with [`page_processes`]). True if it was ended.
    pub fn end_process(pid: u32) -> bool {
        use windows::Win32::System::Threading::TerminateProcess;
        let Some(p) = Process::open(pid, PROCESS_TERMINATE) else { return false };
        unsafe { TerminateProcess(p.0, 1) }.is_ok()
    }

    /// A cap on the processor time of the web engine: a Windows job that Pelagic's own process joins before the
    /// engine starts, so the engine and every process it starts (one or more per site) are born in it. (Taking in the
    /// engine's main process once it was running came too late for its network process, started outside the job: if
    /// that one ended, the engine couldn't start it again inside the job, and no page loaded any more.) What Pelagic
    /// starts itself leaves the job: [`spawn_uncapped`].
    pub struct CpuCap {
        job: HANDLE,
        percent: Option<u32>,
    }

    impl CpuCap {
        /// Before the web engine starts. None if Windows won't put Pelagic in a job of its own.
        pub fn new() -> Option<CpuCap> {
            let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }.ok()?;
            // the job is there for the processor cap alone: whatever is started in it may be started outside it
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            let _ = unsafe {
                SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const info).cast(),
                                        size_of_val(&info) as u32)
            };
            if unsafe { AssignProcessToJobObject(job, GetCurrentProcess()) }.is_err() {
                let _ = unsafe { CloseHandle(job) };
                return None;
            }
            Some(CpuCap { job, percent: None })
        }

        /// `percent` of the whole processor, or None for no cap.
        pub fn set(&mut self, percent: Option<u32>) -> Result<(), String> {
            let percent = percent.map(|p| p.clamp(1, 100)).filter(|p| *p < 100);
            if percent == self.percent {
                return Ok(());
            }
            let mut info = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION::default();
            if let Some(p) = percent {
                info.ControlFlags = JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
                info.Anonymous.CpuRate = p * 100;
            }
            unsafe {
                SetInformationJobObject(self.job, JobObjectCpuRateControlInformation, (&raw const info).cast(),
                                        size_of_val(&info) as u32)
            }
            .map_err(|e| e.message())?;
            self.percent = percent;
            Ok(())
        }
    }

    impl Drop for CpuCap {
        fn drop(&mut self) {
            // the job outlives this handle while processes are in it: lift the cap first
            let _ = self.set(None);
            let _ = unsafe { CloseHandle(self.job) };
        }
    }

    /// Starts a program outside the processor cap's job, so that what Pelagic starts (Explorer, another Pelagic) isn't
    /// capped along with its web engine; inside it if Windows won't allow that (Pelagic itself was started in a job
    /// that keeps what is started in it). `flags`: its other creation flags.
    pub fn spawn_uncapped(cmd: &mut std::process::Command, flags: u32) -> std::io::Result<std::process::Child> {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB.0);
        cmd.spawn().or_else(|_| cmd.creation_flags(flags).spawn())
    }

    pub fn is_playing_audio(view: &WebView) -> bool {
        let Ok(w) = view.webview().cast::<ICoreWebView2_8>() else { return false };
        let mut on = BOOL::default();
        unsafe { w.IsDocumentPlayingAudio(&mut on) }.is_ok() && on.as_bool()
    }

    /// Turns a tab's sound off or on.
    pub fn set_muted(view: &WebView, muted: bool) {
        if let Ok(w) = view.webview().cast::<ICoreWebView2_8>() {
            let _ = unsafe { w.SetIsMuted(muted) };
        }
    }

    /// Deletes data from the engine's profile (shared by every tab). `since`: only what came after this time (seconds
    /// since the Unix epoch), None for everything. `done` is told whether the engine did it.
    pub fn clear_browsing_data(view: &WebView, what: Wipe, since: Option<f64>, done: impl FnOnce(bool) + 'static) {
        let mut kinds = 0;
        if what.site_data {
            kinds |= COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE.0;
        }
        if what.cache {
            kinds |= COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE.0 | COREWEBVIEW2_BROWSING_DATA_KINDS_CACHE_STORAGE.0;
        }
        if what.history {
            kinds |= COREWEBVIEW2_BROWSING_DATA_KINDS_BROWSING_HISTORY.0 | COREWEBVIEW2_BROWSING_DATA_KINDS_DOWNLOAD_HISTORY.0;
        }
        let kinds = COREWEBVIEW2_BROWSING_DATA_KINDS(kinds);
        if kinds.0 == 0 {
            return done(true);
        }
        let profile = view.webview().cast::<ICoreWebView2_13>().ok()
            .and_then(|w| unsafe { w.Profile() }.ok())
            .and_then(|p| p.cast::<ICoreWebView2Profile2>().ok());
        let Some(profile) = profile else { return done(false) };
        let done = std::rc::Rc::new(std::cell::RefCell::new(Some(done)));
        let after = done.clone();
        let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |error| {
            if let Some(f) = after.borrow_mut().take() {
                f(error.is_ok());
            }
            Ok(())
        }));
        let started = match since {
            // (up to a day from now: the end of the range is "everything since")
            Some(t) => unsafe { profile.ClearBrowsingDataInTimeRange(kinds, t, crate::store::now() + 86_400.0, &handler) },
            None => unsafe { profile.ClearBrowsingData(kinds, &handler) },
        };
        if started.is_err()
            && let Some(f) = done.borrow_mut().take()
        {
            f(false);
        }
    }

    /// Asks the engine to keep a tab's memory small (it drops caches and moves what it can out of the way).
    pub fn set_low_memory(view: &WebView, low: bool) {
        let level = if low { MemoryUsageLevel::Low } else { MemoryUsageLevel::Normal };
        let _ = view.set_memory_usage_level(level);
    }

    /// Pauses a hidden tab: it keeps its page but stops running until it is shown (or resumed).
    pub fn pause(view: &WebView, done: impl FnOnce(bool) + 'static) {
        let Ok(w) = view.webview().cast::<ICoreWebView2_3>() else { return done(false) };
        let done = std::rc::Rc::new(std::cell::RefCell::new(Some(done)));
        let after = done.clone();
        let handler = TrySuspendCompletedHandler::create(Box::new(move |error, paused| {
            if let Some(f) = after.borrow_mut().take() {
                f(error.is_ok() && paused);
            }
            Ok(())
        }));
        if unsafe { w.TrySuspend(&handler) }.is_err()
            && let Some(f) = done.borrow_mut().take()
        {
            f(false);
        }
    }

    pub fn resume(view: &WebView) {
        if let Ok(w) = view.webview().cast::<ICoreWebView2_3>() {
            let _ = unsafe { w.Resume() };
        }
    }

    pub fn is_paused(view: &WebView) -> bool {
        let Ok(w) = view.webview().cast::<ICoreWebView2_3>() else { return false };
        let mut on = BOOL::default();
        unsafe { w.IsSuspended(&mut on) }.is_ok() && on.as_bool()
    }

    /// The engine's number for the page a tab shows, to match it with a process.
    pub fn frame_id(view: &WebView) -> Option<u32> {
        let w: ICoreWebView2_20 = view.webview().cast().ok()?;
        let mut id = 0;
        unsafe { w.FrameId(&mut id) }.ok().map(|()| id)
    }

    /// Which process runs each tab's page: frame number -> process id. `view` is any web view of the profile.
    pub fn page_processes(view: &WebView, done: impl FnOnce(HashMap<u32, u32>) + 'static) {
        let Ok(env) = view.environment().cast::<ICoreWebView2Environment13>() else { return done(HashMap::new()) };
        let handler = GetProcessExtendedInfosCompletedHandler::create(Box::new(move |_, list| {
            done(list.and_then(|l| main_frames(&l).ok()).unwrap_or_default());
            Ok(())
        }));
        if let Err(e) = unsafe { env.GetProcessExtendedInfos(&handler) } {
            eprintln!("could not list the web engine's processes: {e}");
        }
    }

    fn main_frames(list: &ICoreWebView2ProcessExtendedInfoCollection) -> windows::core::Result<HashMap<u32, u32>> {
        let mut out = HashMap::new();
        unsafe {
            let mut n = 0;
            list.Count(&mut n)?;
            for i in 0..n {
                let process = list.GetValueAtIndex(i)?;
                let mut pid = 0;
                process.ProcessInfo()?.ProcessId(&mut pid)?;
                // the iterator doesn't keep its collection alive: hold on to it while walking
                let collection = process.AssociatedFrameInfos()?;
                let frames = collection.GetIterator()?;
                let mut more = BOOL::default();
                frames.HasCurrent(&mut more)?;
                while more.as_bool() {
                    let frame: ICoreWebView2FrameInfo2 = frames.GetCurrent()?.cast()?;
                    let mut kind = COREWEBVIEW2_FRAME_KIND::default();
                    frame.FrameKind(&mut kind)?;
                    if kind == COREWEBVIEW2_FRAME_KIND_MAIN_FRAME {
                        let mut id = 0;
                        frame.FrameId(&mut id)?;
                        out.insert(id, pid as u32);
                    }
                    frames.MoveNext(&mut more)?;
                }
            }
        }
        Ok(out)
    }
}

/// Other systems: no measurements or engine controls yet (sleeping tabs still work).
#[cfg(not(windows))]
pub use other_engine::*;

#[cfg(not(windows))]
mod other_engine {
    use super::{Usage, Wipe};
    use std::collections::HashMap;
    use wry::WebView;

    pub fn usage_of(_pids: &[u32]) -> HashMap<u32, Usage> { HashMap::new() }
    pub fn every_process() -> HashMap<u32, Usage> { HashMap::new() }
    pub fn in_front(_window: &tao::window::Window) -> bool { true }
    pub fn away() -> std::time::Duration { std::time::Duration::ZERO }
    pub fn total_memory() -> u64 { 0 }
    pub fn web_processes(_view: &WebView) -> Vec<u32> { Vec::new() }
    pub fn end_process(_pid: u32) -> bool { false }

    pub struct CpuCap;
    impl CpuCap {
        pub fn new() -> Option<CpuCap> { None }
        pub fn set(&mut self, _percent: Option<u32>) -> Result<(), String> { Ok(()) }
    }
    pub fn spawn_uncapped(cmd: &mut std::process::Command, _flags: u32) -> std::io::Result<std::process::Child> { cmd.spawn() }

    pub fn is_playing_audio(_view: &WebView) -> bool { false }
    pub fn set_muted(_view: &WebView, _muted: bool) {}
    pub fn clear_browsing_data(_view: &WebView, _what: Wipe, _since: Option<f64>, done: impl FnOnce(bool) + 'static) { done(false) }
    pub fn set_low_memory(_view: &WebView, _low: bool) {}
    pub fn pause(_view: &WebView, done: impl FnOnce(bool) + 'static) { done(false) }
    pub fn resume(_view: &WebView) {}
    pub fn is_paused(_view: &WebView) -> bool { false }
    pub fn frame_id(_view: &WebView) -> Option<u32> { None }
    pub fn page_processes(_view: &WebView, done: impl FnOnce(HashMap<u32, u32>) + 'static) { done(HashMap::new()) }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_measured() {
        let me = std::process::id();
        let hold = vec![7u8; 32 << 20]; // 32 MB that is certainly in use
        let before = every_process();
        #[cfg(target_arch = "x86_64")]
        let clock = unsafe { core::arch::x86_64::_rdtsc() };
        let start = std::time::Instant::now();
        let mut x = 0u64;
        while start.elapsed().as_millis() < 500 {
            x = x.wrapping_add(hold.iter().map(|b| u64::from(*b)).sum::<u64>());
        }
        let after = every_process();
        #[cfg(target_arch = "x86_64")]
        let clock = unsafe { core::arch::x86_64::_rdtsc() } - clock;
        assert!(x > 0);
        let mine = before[&me];
        assert!(mine.memory > 32 << 20 && mine.memory < total_memory(), "{mine:?}");
        let ran = after[&me].cycles - mine.cycles;
        assert!(ran > 0);
        // between them all processes, the idle one included, account for every processor's clock
        #[cfg(target_arch = "x86_64")]
        {
            let all: u64 = after.iter().filter_map(|(p, u)| Some(u.cycles.saturating_sub(before.get(p)?.cycles))).sum();
            let processors = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
            let share = all as f64 / (clock as f64 * processors as f64);
            eprintln!("cycles accounted for: {:.0} % of the processor; this thread: {:.2} processors",
                      share * 100.0, ran as f64 / clock as f64);
            assert!((0.75..1.25).contains(&share), "{share}");
        }
        assert!(usage_of(&[u32::MAX - 1]).is_empty());
    }
}
