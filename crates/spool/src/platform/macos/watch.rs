//! Tells the run loop when the config file changes, with no thread and no
//! polling: a kqueue watches the config folder (editors that save by renaming a
//! new file into place) and the file itself (editors that write in place), and
//! the kqueue's descriptor sits on the main run loop as a CFFileDescriptor, so
//! the callback runs on the main thread only when something happened.

use std::ffi::c_void;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::ptr;
use std::rc::Rc;
use std::time::Duration;

use rustix::event::kqueue::{Event, EventFilter, EventFlags, VnodeEvents, kevent, kqueue};
use rustix::fs::{Mode, OFlags, open};

use super::cf::Cf;
use super::sys::{
    CFFileDescriptorCreate, CFFileDescriptorCreateRunLoopSource, CFFileDescriptorEnableCallBacks,
    CFRunLoopAddSource, CFRunLoopContext, CFRunLoopGetCurrent, CFTypeRef,
    kCFFileDescriptorReadCallBack, kCFRunLoopCommonModes,
};
use super::{Inbox, Raw};

pub struct ConfigWatch {
    kq: OwnedFd,
    /// The folder and the file, open only so the kqueue can watch them.
    folder: OwnedFd,
    file: Option<OwnedFd>,
    path: PathBuf,
    inbox: Rc<Inbox>,
    descriptor: Option<Cf>,
}

impl ConfigWatch {
    /// Starts watching `path` (its folder must exist) for the rest of the
    /// process, on this thread's run loop (the main one, in Spool); false
    /// when the OS refuses, and reloading stays manual.
    pub fn start(path: &Path, inbox: Rc<Inbox>) -> bool {
        let Some(folder) = path.parent() else {
            return false;
        };
        let (Ok(kq), Ok(folder)) = (
            kqueue(),
            open(folder, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()),
        ) else {
            return false;
        };
        let mut watch = Box::new(ConfigWatch {
            kq,
            folder,
            file: None,
            path: path.to_owned(),
            inbox,
            descriptor: None,
        });
        watch.arm();
        let kq = watch.kq.as_raw_fd();
        // Lives for the rest of the process: the run loop calls back into it.
        let raw = Box::into_raw(watch);
        let context = CFRunLoopContext {
            version: 0,
            info: raw.cast::<c_void>(),
            retain: None,
            release: None,
            copy_description: None,
        };
        // SAFETY: `raw` is never freed, so `info` stays valid for every
        // callback, and nothing else holds a reference to it. The kqueue fd
        // lives as long as `raw` (closeOnInvalidate is 0: its OwnedFd closes
        // it). The run loop retains the source, which retains the descriptor.
        unsafe {
            let Some(descriptor) = Cf::owned(CFFileDescriptorCreate(
                ptr::null(),
                kq,
                0,
                changed,
                &raw const context,
            )) else {
                return false;
            };
            CFFileDescriptorEnableCallBacks(descriptor.as_ptr(), kCFFileDescriptorReadCallBack);
            let Some(source) = Cf::owned(CFFileDescriptorCreateRunLoopSource(
                ptr::null(),
                descriptor.as_ptr(),
                0,
            )) else {
                return false;
            };
            CFRunLoopAddSource(
                CFRunLoopGetCurrent(),
                source.as_ptr(),
                kCFRunLoopCommonModes,
            );
            (*raw).descriptor = Some(descriptor);
        }
        true
    }

    /// (Re)registers the folder and, if it exists, the file: after a
    /// rename-into-place save the old file descriptor watches a deleted file.
    fn arm(&mut self) {
        let wanted = VnodeEvents::WRITE
            | VnodeEvents::EXTEND
            | VnodeEvents::DELETE
            | VnodeEvents::RENAME
            | VnodeEvents::ATTRIBUTES;
        self.file = open(&self.path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()).ok();
        let flags = EventFlags::ADD | EventFlags::CLEAR;
        let mut changes = vec![Event::new(
            EventFilter::Vnode {
                vnode: self.folder.as_raw_fd(),
                flags: VnodeEvents::WRITE,
            },
            flags,
            ptr::null_mut(),
        )];
        if let Some(file) = &self.file {
            changes.push(Event::new(
                EventFilter::Vnode {
                    vnode: file.as_raw_fd(),
                    flags: wanted,
                },
                flags,
                ptr::null_mut(),
            ));
        }
        let mut none: Vec<Event> = Vec::new();
        // SAFETY: the watched descriptors are owned by `self`, alongside the
        // kqueue, so they stay valid as long as it does (a replaced file
        // descriptor is dropped, which removes its kqueue entry).
        if let Err(e) =
            unsafe { kevent(self.kq.as_fd(), &changes, &mut none, Some(Duration::ZERO)) }
        {
            tracing::warn!("couldn't watch the config file: {e}");
        }
    }

    /// Takes the pending events off the kqueue.
    fn drain(&self) {
        let mut events: Vec<Event> = Vec::with_capacity(8);
        // SAFETY: as in `arm`; no changes are registered here.
        _ = unsafe { kevent(self.kq.as_fd(), &[], &mut events, Some(Duration::ZERO)) };
    }
}

unsafe extern "C" fn changed(descriptor: CFTypeRef, _types: usize, info: *mut c_void) {
    // SAFETY: info is the leaked ConfigWatch, only touched on the main thread.
    let Some(watch) = (unsafe { info.cast::<ConfigWatch>().as_mut() }) else {
        return;
    };
    watch.drain();
    watch.arm();
    watch.inbox.push(Raw::ConfigTouched);
    // SAFETY: the descriptor is live; callbacks are one-shot until re-enabled.
    unsafe { CFFileDescriptorEnableCallBacks(descriptor, kCFFileDescriptorReadCallBack) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::macos::sys::{CFRunLoopRunInMode, kCFRunLoopDefaultMode};

    fn touched(inbox: &Inbox) -> bool {
        // SAFETY: runs this thread's run loop briefly, in the default mode.
        unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.3, 0) };
        inbox.take().iter().any(|r| matches!(r, Raw::ConfigTouched))
    }

    #[test]
    fn edits_in_place_and_by_rename_are_both_seen() {
        let dir = std::env::temp_dir().join(format!("spool-watch-{}", std::process::id()));
        _ = std::fs::create_dir_all(&dir);
        let path = dir.join("config.toml");
        _ = std::fs::write(&path, "gap = 8\n");
        let inbox = Rc::new(Inbox::default());
        assert!(ConfigWatch::start(&path, inbox.clone()));
        assert!(!touched(&inbox), "quiet until something changes");

        _ = std::fs::write(&path, "gap = 9\n");
        assert!(touched(&inbox), "written in place");

        let tmp = dir.join("config.toml.tmp");
        _ = std::fs::write(&tmp, "gap = 10\n");
        _ = std::fs::rename(&tmp, &path);
        assert!(touched(&inbox), "renamed into place");

        _ = std::fs::write(&path, "gap = 11\n");
        assert!(touched(&inbox), "and the new file is watched too");
        _ = std::fs::remove_dir_all(&dir);
    }
}
