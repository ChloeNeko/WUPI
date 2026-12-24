//! One WUPI per folder. Opening it again brings the open window forward, and a folder it can't
//! use says so: either used to look like nothing happened at all.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Result;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long opening WUPI waits for one that is still closing (it saves the story's cache first).
const CLOSING: Duration = Duration::from_secs(20);

/// The folder's lock, held for as long as WUPI runs. None: another WUPI has it. `asked` is told
/// each time it's found taken, and says whether the other one answered.
pub fn lock(root: &Path, wait: Duration, asked: impl Fn() -> bool) -> Result<Option<File>> {
    std::fs::create_dir_all(root)?;
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(root.join(".wupi.lock"))?;
    let began = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) if asked() || began.elapsed() >= wait => return Ok(None),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(100)),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// Before anything else in the folder is touched. None: WUPI shouldn't start, and whoever opened
/// it has been shown why.
pub fn enter(root: &Path) -> Option<File> {
    let woke = std::cell::Cell::new(false);
    let got = lock(root, CLOSING, || {
        woke.set(signal::wake_other(root));
        woke.get()
    });
    match got {
        Ok(Some(lock)) => {
            signal::open(root);
            Some(lock)
        }
        Ok(None) => {
            if !woke.get() {
                signal::tell("WUPI is already running from this folder.\n\nIf you can't see it, look for its icon near the clock, or close it in Task Manager and open WUPI again.");
            }
            None
        }
        Err(e) => {
            signal::tell(&format!("WUPI can't save anything in its own folder, so it can't start:\n\n{}\n\nMove the WUPI folder somewhere you can change files, such as Documents, and open it again.\n\n({e})", root.display()));
            None
        }
    }
}

pub use signal::{leaving, listen};

#[cfg(windows)]
mod signal {
    use std::path::Path;
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{CreateEventW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE};
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, MessageBoxW, ASFW_ANY, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND};

    static EVENT: AtomicIsize = AtomicIsize::new(0);
    static LEAVING: AtomicBool = AtomicBool::new(false);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// The same for one folder however its path is spelled (FNV-1a).
    pub(super) fn name(root: &Path) -> Vec<u16> {
        let path = root.canonicalize().unwrap_or_else(|_| root.to_path_buf()).to_string_lossy().to_lowercase();
        let hash = path.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
        wide(&format!("Local\\WUPI-wake-{hash:016x}"))
    }

    pub(super) fn create(root: &Path) -> HANDLE {
        // SAFETY: the name is a NUL-terminated string that outlives the call.
        unsafe { CreateEventW(null(), 0, 0, name(root).as_ptr()) }
    }

    /// From here on, opening WUPI again can be heard. It's kept until `listen` answers.
    pub fn open(root: &Path) {
        EVENT.store(create(root) as isize, Ordering::Release);
    }

    /// Calls `wake` each time WUPI is opened again, until it's closing.
    pub fn listen(wake: impl Fn() + Send + 'static) {
        let event = EVENT.load(Ordering::Acquire);
        if event == 0 {
            return;
        }
        std::thread::spawn(move || wait(event, &LEAVING, wake));
    }

    pub(super) fn wait(event: isize, leaving: &AtomicBool, wake: impl Fn()) {
        // SAFETY: the event stays open until this, its only waiter, closes it.
        while unsafe { WaitForSingleObject(event as HANDLE, INFINITE) } == 0 && !leaving.load(Ordering::Acquire) {
            wake();
        }
        unsafe { CloseHandle(event as HANDLE) };
    }

    /// WUPI is closing: whoever opens it now waits for the folder instead of waking this one.
    pub fn leaving() {
        LEAVING.store(true, Ordering::Release);
        let event = EVENT.swap(0, Ordering::AcqRel);
        if event != 0 {
            // SAFETY: only the listener closes it, and only after this wakes it.
            unsafe { SetEvent(event as HANDLE) };
        }
    }

    /// Asks the WUPI that has this folder to come forward. False: none is listening.
    pub fn wake_other(root: &Path) -> bool {
        // SAFETY: a NUL-terminated name, and the handle is closed right here.
        unsafe {
            let event = OpenEventW(EVENT_MODIFY_STATE, 0, name(root).as_ptr());
            if event.is_null() {
                return false;
            }
            // Windows only lets a window come forward when the program in front allows it.
            AllowSetForegroundWindow(ASFW_ANY);
            let heard = SetEvent(event) != 0;
            CloseHandle(event);
            heard
        }
    }

    pub fn tell(text: &str) {
        eprintln!("{text}");
        // SAFETY: both strings are NUL-terminated and outlive the call.
        unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("WUPI").as_ptr(), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND) };
    }
}

#[cfg(not(windows))]
mod signal {
    use std::path::Path;
    pub fn open(_: &Path) {}
    pub fn listen(_: impl Fn() + Send + 'static) {}
    pub fn leaving() {}
    pub fn wake_other(_: &Path) -> bool {
        false
    }
    pub fn tell(text: &str) {
        eprintln!("{text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("wupi-lock-{}", rand::random::<u64>()))
    }

    #[test]
    fn a_folder_opens_once_and_waits_for_one_that_is_closing() {
        let dir = folder();
        let first = lock(&dir, Duration::ZERO, || false).unwrap().unwrap();
        assert!(lock(&dir, Duration::from_millis(200), || false).unwrap().is_none(), "nobody answered");
        let began = Instant::now();
        assert!(lock(&dir, Duration::from_secs(20), || true).unwrap().is_none(), "the open one came forward");
        assert!(began.elapsed() < Duration::from_secs(5));
        let closing = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(first);
        });
        let second = lock(&dir, Duration::from_secs(20), || false).unwrap();
        assert!(second.is_some(), "it opens as soon as the last one is gone");
        closing.join().unwrap();
        drop(second);
        std::fs::remove_file(dir.join(".wupi.lock")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_an_error() {
        let file = folder();
        std::fs::write(&file, "in the way").unwrap();
        assert!(lock(&file, Duration::ZERO, || false).is_err());
        std::fs::remove_file(file).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn opening_it_again_wakes_the_open_one_until_it_closes() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static LEAVING: AtomicBool = AtomicBool::new(false);
        let dir = folder();
        assert!(!signal::wake_other(&dir));
        let event = signal::create(&dir) as isize;
        let (tx, rx) = std::sync::mpsc::channel();
        let listener = std::thread::spawn(move || signal::wait(event, &LEAVING, || tx.send(()).unwrap()));
        assert!(signal::wake_other(&dir));
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        LEAVING.store(true, Ordering::Release);
        assert!(signal::wake_other(&dir));
        listener.join().unwrap();
        assert!(!signal::wake_other(&dir), "a closing WUPI answers nobody");
    }
}
