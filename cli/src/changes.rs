//! Hears from the system that something under a folder changed, so a large repository need not be
//! looked through to find that nothing did. It says neither what nor whether Git would count it,
//! and not all: macOS tells of a file written to only once it is closed. A look at the repository
//! is still what decides (`watch_repository` in server.rs); this only says when one is due.

use std::path::PathBuf;

use tokio::sync::Notify;

/// Has the system say when anything in `folders` changes from now on, for as long as Yin runs.
/// None where it can't, or not for certain: on a volume other machines write to as well.
pub fn heard(folders: &[PathBuf]) -> Option<&'static Notify> {
    system::heard(folders)
}

#[cfg(target_os = "macos")]
mod system {
    use std::ffi::{c_char, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr::null;

    use tokio::sync::Notify;

    /// An object of the system's: a string, an array, a queue or a stream.
    type Object = *const c_void;

    #[repr(C)]
    struct Context {
        version: isize,
        info: Object,
        retain: Object,
        release: Object,
        describe: Object,
    }

    type Callback =
        extern "C" fn(stream: Object, info: Object, count: usize, paths: *mut c_void, flags: *const u32, ids: *const u64);

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeArrayCallBacks: c_void;
        fn CFStringCreateWithBytes(allocator: Object, bytes: *const u8, length: isize, encoding: u32, external: u8) -> Object;
        fn CFArrayCreate(allocator: Object, values: *const Object, count: isize, callbacks: Object) -> Object;
        fn CFRelease(object: Object);
    }

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn FSEventStreamCreate(
            allocator: Object,
            callback: Callback,
            context: *const Context,
            paths: Object,
            since: u64,
            latency: f64,
            flags: u32,
        ) -> Object;
        fn FSEventStreamSetDispatchQueue(stream: Object, queue: Object);
        fn FSEventStreamStart(stream: Object) -> u8;
        fn FSEventStreamInvalidate(stream: Object);
        fn FSEventStreamRelease(stream: Object);
    }

    unsafe extern "C" {
        fn dispatch_queue_create(label: *const c_char, attributes: Object) -> Object;
    }

    const UTF8: u32 = 0x0800_0100;
    const SINCE_NOW: u64 = u64::MAX;
    /// Tells of a folder watched that is itself moved or removed, too.
    const WATCH_ROOT: u32 = 0x4;
    /// What changes this soon after another is told with it: a file saved by way of another, or a
    /// commit, is done by then.
    const LATENCY: f64 = 0.2;
    /// A volume of this machine's own (`MNT_LOCAL`).
    const LOCAL: u32 = 0x1000;

    extern "C" fn changed(_: Object, info: Object, _: usize, _: *mut c_void, _: *const u32, _: *const u64) {
        // SAFETY: `info` is the `Notify` that `heard` leaked, which lives as long as the process;
        // it may be told from any thread.
        unsafe { &*info.cast::<Notify>() }.notify_one();
    }

    pub fn heard(folders: &[PathBuf]) -> Option<&'static Notify> {
        let local = |folder: &Path| rustix::fs::statfs(folder).is_ok_and(|volume| volume.f_flags & LOCAL != 0);
        if folders.is_empty() || !folders.iter().all(|folder| local(folder)) {
            return None;
        }
        let notify: &'static Notify = Box::leak(Box::default());
        let context =
            Context { version: 0, info: (&raw const *notify).cast(), retain: null(), release: null(), describe: null() };
        // SAFETY: each object is checked before it is used, and released once by whom made it; the
        // array keeps the strings, and the stream the array. `context` is copied, and what it points
        // to is never freed. The stream, once started, is kept for as long as the process runs.
        unsafe {
            let names: Vec<Object> = folders
                .iter()
                .map(|folder| folder.as_os_str().as_bytes())
                .map(|name| CFStringCreateWithBytes(null(), name.as_ptr(), name.len() as isize, UTF8, 0))
                .collect();
            // A path that is not UTF-8 makes no string.
            let all = names.iter().all(|name| !name.is_null());
            let paths = if all {
                CFArrayCreate(null(), names.as_ptr(), names.len() as isize, &raw const kCFTypeArrayCallBacks)
            } else {
                null()
            };
            names.into_iter().filter(|name| !name.is_null()).for_each(|name| CFRelease(name));
            if paths.is_null() {
                return None;
            }
            let stream = FSEventStreamCreate(null(), changed, &raw const context, paths, SINCE_NOW, LATENCY, WATCH_ROOT);
            CFRelease(paths);
            let queue = dispatch_queue_create(c"yin.changes".as_ptr(), null());
            if stream.is_null() || queue.is_null() {
                return None;
            }
            FSEventStreamSetDispatchQueue(stream, queue);
            if FSEventStreamStart(stream) == 0 {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                return None;
            }
        }
        Some(notify)
    }
}

/// Linux tells of one folder at a time, not of all inside it.
#[cfg(not(target_os = "macos"))]
mod system {
    pub fn heard(_folders: &[std::path::PathBuf]) -> Option<&'static tokio::sync::Notify> {
        None
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::time::Duration;

    #[tokio::test]
    async fn a_change_deep_inside_is_heard_and_nothing_is_when_nothing_changes() {
        let dir = std::env::temp_dir().join(format!("yin-heard-{}", crate::random_token(8)));
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/b/c"), "1").unwrap();
        let within = |wait: u64| tokio::time::sleep(Duration::from_millis(wait));
        let heard = super::heard(std::slice::from_ref(&dir)).unwrap();
        // What was done just before may still be told of.
        within(700).await;
        let _ = tokio::time::timeout(Duration::ZERO, heard.notified()).await;
        assert!(tokio::time::timeout(Duration::from_millis(600), heard.notified()).await.is_err());
        // Yin reads the repository's index out of it at each read, which is no change there.
        let out = std::env::temp_dir().join(format!("yin-copy-{}", crate::random_token(8)));
        crate::git::copy_index(&dir.join("a/b/c"), &out, None).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"1");
        std::fs::remove_file(&out).unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(600), heard.notified()).await.is_err());
        std::fs::write(dir.join("a/b/c"), "2").unwrap();
        assert!(tokio::time::timeout(Duration::from_secs(5), heard.notified()).await.is_ok());
        assert!(super::heard(&[dir.join("gone")]).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
