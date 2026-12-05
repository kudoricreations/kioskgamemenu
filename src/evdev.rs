//! Nonexclusive input monitoring after the menu has released SDL.

use std::collections::{HashMap, HashSet};
use std::ffi::{CString, c_char, c_int, c_void};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::ptr::{self, NonNull};

unsafe extern "C" {
    fn kiosk_input_open(path: *const c_char, device: *mut *mut c_void) -> c_int;
    fn kiosk_input_close(device: *mut c_void);
    fn kiosk_input_activity(device: *mut c_void) -> c_int;
}

struct Device(NonNull<c_void>);

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: this is the only owner of the device.
        unsafe { kiosk_input_close(self.0.as_ptr()) }
    }
}

#[derive(Default)]
pub struct Monitor {
    // Inodes distinguish unplugged devices from new ones reusing the same name.
    nodes: HashMap<u64, Option<Device>>,
}

impl Monitor {
    // None means coverage is incomplete, so inactivity cannot be inferred.
    pub fn activity(&mut self) -> Option<bool> {
        let mut seen = HashSet::new();
        let mut reliable = true;
        let mut active = false;
        let mut monitored = false;

        for entry in fs::read_dir("/dev/input").ok()? {
            let entry = entry.ok()?;
            if !entry.file_name().as_bytes().starts_with(b"event") {
                continue;
            }
            let inode = match entry.metadata() {
                Ok(metadata) => metadata.ino(),
                Err(_) => {
                    reliable = false;
                    continue;
                }
            };
            seen.insert(inode);
            let node = self.nodes.entry(inode);
            let device = match node {
                std::collections::hash_map::Entry::Occupied(node) => node.into_mut(),
                std::collections::hash_map::Entry::Vacant(node) => {
                    let path = CString::new(entry.path().as_os_str().as_bytes()).ok()?;
                    let mut device = ptr::null_mut();
                    // SAFETY: path is NUL terminated and the output pointer is writable.
                    let result = unsafe { kiosk_input_open(path.as_ptr(), &mut device) };
                    if result < 0 {
                        // Hotplug permissions can take time to settle. Retry on the next pass.
                        reliable = false;
                        continue;
                    }
                    node.insert(NonNull::new(device).map(Device))
                }
            };
            if let Some(device) = device {
                monitored = true;
                // SAFETY: this device is still owned and only sampled here.
                match unsafe { kiosk_input_activity(device.0.as_ptr()) } {
                    0 => {}
                    1 => active = true,
                    _ => {
                        reliable = false;
                        // Reopening resamples held axes after a dropped event or disconnect.
                        seen.remove(&inode);
                    }
                }
            }
        }
        self.nodes.retain(|inode, _| seen.contains(inode));
        (reliable && monitored).then_some(active)
    }
}
