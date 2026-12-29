//! Keeps the own memory small. Linux counts every file and folder that was looked at to the service, and only drops
//! them when memory is short. After a search through the whole disk that is more than half a gigabyte.

use crate::units::{field, reclaimable};
use std::fs::{read_to_string, write};
use std::path::PathBuf;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

/// Less is not worth the work.
const ENOUGH: u64 = 48 << 20;

/// The group of the own service. Started in a terminal the group has other programs in it, they are left alone.
fn own_group() -> Option<PathBuf> {
    group(&read_to_string("/proc/self/cgroup").ok()?)
}

fn group(text: &str) -> Option<PathBuf> {
    let path = text.lines().find_map(|l| l.strip_prefix("0::/"))?;
    path.ends_with("/resguard.service").then(|| PathBuf::from("/sys/fs/cgroup").join(path))
}

/// Cache that no program has open now.
fn unused(stat: &str) -> u64 {
    let active = field(stat, "active_file").saturating_sub(field(stat, "file_mapped"));
    reclaimable(stat) + active
}

/// Gives cached files and folders back to the computer when there are many.
pub fn give_back_caches() {
    let Some(dir) = own_group() else { return };
    let bytes = unused(&read_to_string(dir.join("memory.stat")).unwrap_or_default());
    if bytes < ENOUGH {
        return;
    }
    let file = dir.join("memory.reclaim");
    // Only caches, nothing is moved to swap. Older kernels do not know the second word. Linux reports "try again"
    // when it found a little less than asked for, which is fine.
    if write(&file, format!("{bytes} swappiness=0")).is_err_and(|e| e.raw_os_error() == Some(libc::EINVAL)) {
        let _ = write(&file, bytes.to_string());
    }
}

/// Gives memory back that the program itself does not need any more.
pub fn trim() {
    // SAFETY: no preconditions; it only returns free pages.
    unsafe { libc::malloc_trim(0) };
}

/// Keeps the caches small while something reads many files, until it is dropped.
pub struct Watch(Option<(Sender<()>, JoinHandle<()>)>);

impl Watch {
    pub fn start() -> Self {
        let (stop, stopped) = channel();
        let watch = move || {
            while stopped.recv_timeout(Duration::from_millis(500)) == Err(RecvTimeoutError::Timeout) {
                give_back_caches();
            }
        };
        Self(std::thread::Builder::new().spawn(watch).ok().map(|t| (stop, t)))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.0.take() {
            drop(stop);
            let _ = thread.join();
        }
        give_back_caches();
        trim();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_own_service_is_touched() {
        let own = "0::/user.slice/user-1000.slice/user@1000.service/session.slice/resguard.service\n";
        assert!(group(own).unwrap().starts_with("/sys/fs/cgroup/user.slice"));
        assert_eq!(group("0::/user.slice/user-1000.slice/user@1000.service/app.slice/vte-spawn-1.scope\n"), None);
        assert_eq!(group("0::/\n"), None);
    }

    #[test]
    fn counts_only_what_can_be_dropped() {
        let stat = "anon 900\nfile 500\nfile_mapped 40\nshmem 60\ninactive_file 300\nactive_file 100\nslab_reclaimable 700\n";
        assert_eq!(unused(stat), 300 + 700 + 60);
        assert_eq!(unused(""), 0);
    }
}
