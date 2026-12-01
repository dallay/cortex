//! Test-only filesystem diagnostics. Never format native error messages or paths.

use std::cell::RefCell;

fn format_error(operation: &'static str, error: &std::io::Error) -> String {
    format!(
        "[c1-fs-test] operation={operation} errno={:?}",
        error.raw_os_error()
    )
}

pub(super) fn report(operation: &'static str, error: &std::io::Error) {
    eprintln!("{}", format_error(operation, error));
}

/// Reports a failed scan step together with the descriptor pressure of the
/// process, because an exhausted descriptor table is indistinguishable from a
/// closed descriptor unless the errno is known.
fn report_scan_failure(operation: &'static str, error: &std::io::Error) {
    eprintln!(
        "[c1-fs-test] operation={operation} errno={:?} nofile_cur={:?}",
        error.raw_os_error(),
        descriptor_limit().current
    );
}

/// Returns the descriptor limit of the process.
fn descriptor_limit() -> rustix::process::Rlimit {
    rustix::process::getrlimit(rustix::process::Resource::Nofile)
}

/// Returns the directory that lists the descriptors of the process.
fn descriptor_directory() -> &'static str {
    if cfg!(target_os = "macos") {
        "/dev/fd"
    } else {
        "/proc/self/fd"
    }
}

thread_local! {
    static PRE_RENAME_PROBE: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Removes the installed pre-rename probe when it goes out of scope.
pub(super) struct PreRenameProbeGuard;

impl Drop for PreRenameProbeGuard {
    fn drop(&mut self) {
        PRE_RENAME_PROBE.with(|probe| *probe.borrow_mut() = None);
    }
}

/// Installs a probe that runs immediately before the publication rename.
pub(super) fn set_pre_rename_probe(probe: impl Fn() + 'static) -> PreRenameProbeGuard {
    PRE_RENAME_PROBE.with(|slot| *slot.borrow_mut() = Some(Box::new(probe)));
    PreRenameProbeGuard
}

/// Runs the installed pre-rename probe, if any.
pub(super) fn probe_pre_rename() {
    PRE_RENAME_PROBE.with(|probe| {
        if let Some(probe) = probe.borrow().as_ref() {
            probe();
        }
    });
}

/// Reports whether an open descriptor still refers to the given inode.
/// Returns None when a failed scan cannot establish that it is closed.
pub(super) fn descriptor_open_for(device: u64, inode: u64) -> Option<bool> {
    let directory = descriptor_directory();

    // A single descriptor for the directory keeps every lookup relative to it,
    // so no path is ever built from a directory entry name.
    let descriptors = match rustix::fs::open(
        directory,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    ) {
        Ok(descriptors) => descriptors,
        Err(error) => {
            report_scan_failure("descriptor.open_directory", &std::io::Error::from(error));
            return None;
        }
    };

    // Snapshot the slot names before resolving them. Resolving a slot reopens a
    // descriptor, and the descriptor directory lists descriptors as they live.
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            report_scan_failure("descriptor.read_directory", &error);
            return None;
        }
    };
    let mut slots = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                report_scan_failure("descriptor.read_entry", &error);
                return None;
            }
        };
        let name = entry.file_name();
        // The descriptor directory only holds decimal slot names. Rebuilding the
        // name from the parsed number keeps the lookup free of any entry text.
        let Some(slot) = name.to_str().and_then(|text| text.parse::<u32>().ok()) else {
            continue;
        };
        slots.push(slot.to_string());
    }

    let mut conclusive = true;
    for slot in &slots {
        match slot_matches(&descriptors, slot, device, inode) {
            Some(true) => return Some(true),
            Some(false) => {}
            None => conclusive = false,
        }
    }
    if !conclusive {
        eprintln!("{}", format_scan_inconclusive(slots.len()));
    }
    conclusive.then_some(false)
}

/// Formats the summary of a scan that could not classify every descriptor.
fn format_scan_inconclusive(slots: usize) -> String {
    format!("[c1-fs-test] operation=descriptor.scan_inconclusive slots={slots}")
}

/// Widens the signed device identifier of a descriptor the same way the
/// standard library widens it. A socket descriptor reports a negative
/// identifier on this platform, and that identifier still identifies the
/// socket, so the scan must keep comparing it instead of giving up.
#[cfg(target_os = "macos")]
fn widen_device(device: i32) -> u64 {
    device as u64
}

/// Classifies a slot whose device could not be verified because the descriptor
/// could not be reopened. A different inode proves that the slot refers to a
/// different object. An equal inode on an unverified device cannot be ruled
/// out, so the scan stays inconclusive instead of reporting the slot as open.
#[cfg(any(target_os = "macos", test))]
fn classify_unverified_device(inode: u64, target_inode: u64) -> Option<bool> {
    if inode == target_inode {
        None
    } else {
        Some(false)
    }
}

/// Classifies one descriptor slot against the target identity.
/// Returns None when the slot cannot be identified with certainty.
#[cfg(target_os = "macos")]
fn slot_matches(
    descriptors: &rustix::fd::OwnedFd,
    slot: &str,
    device: u64,
    inode: u64,
) -> Option<bool> {
    let stat = match rustix::fs::statat(descriptors, slot, rustix::fs::AtFlags::empty()) {
        Ok(stat) => stat,
        // A closed slot proves that no descriptor refers to the target.
        Err(rustix::io::Errno::BADF) => return Some(false),
        Err(error) => {
            report_scan_failure("descriptor.statat", &std::io::Error::from(error));
            return None;
        }
    };
    // macOS exposes every descriptor as a node of the descriptor filesystem. The
    // node carries the inode of the referenced object but not its device, so the
    // device is only readable from a reopened descriptor. The reopen is
    // non-blocking, so a descriptor on a FIFO cannot stall the scan.
    let handle = match reopen_slot(descriptors, slot, rustix::fs::OFlags::RDONLY) {
        Ok(handle) => handle,
        // A read-only reopen of a write-only descriptor fails with EACCES, so
        // the write mode is tried as well to verify the device of the target.
        Err(_) => match reopen_slot(descriptors, slot, rustix::fs::OFlags::WRONLY) {
            Ok(handle) => handle,
            // The slot cannot be reopened at all, so the device of the referenced
            // object stays unknown and only the inode stays verifiable.
            Err(error) => {
                report_scan_failure("descriptor.reopen", &std::io::Error::from(error));
                return classify_unverified_device(stat.st_ino, inode);
            }
        },
    };
    let reopened = match rustix::fs::fstat(&handle) {
        Ok(stat) => stat,
        Err(error) => {
            report_scan_failure("descriptor.fstat", &std::io::Error::from(error));
            return None;
        }
    };
    let reopened_device = widen_device(reopened.st_dev);
    Some(reopened_device == device && reopened.st_ino == inode)
}

/// Reopens a descriptor slot with the given access mode.
#[cfg(target_os = "macos")]
fn reopen_slot(
    descriptors: &rustix::fd::OwnedFd,
    slot: &str,
    access: rustix::fs::OFlags,
) -> Result<rustix::fd::OwnedFd, rustix::io::Errno> {
    rustix::fs::openat(
        descriptors,
        slot,
        access | rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
}

/// Classifies the result of the lookup that follows a missing link target.
/// Only a missing link proves that the descriptor is closed. Any other error
/// leaves the state of the descriptor unknown, so the scan stays inconclusive
/// instead of reporting a closed descriptor without evidence.
#[cfg(any(not(target_os = "macos"), test))]
fn classify_missing_link(error: rustix::io::Errno) -> Option<bool> {
    match error {
        // The link itself is gone, so the descriptor is closed.
        rustix::io::Errno::NOENT => Some(false),
        // Any other error does not establish the absence of the link.
        _ => None,
    }
}

/// Resolution attempts for a slot whose link still exists while its target
/// cannot be resolved.
///
/// A descriptor closed by another thread leaves that state for a moment: the
/// descriptor directory still lists the entry while the target is already gone.
/// Resolving the slot again separates a transient close from an identity that
/// cannot be established at all.
#[cfg(not(target_os = "macos"))]
const DANGLING_SLOT_ATTEMPTS: u32 = 4;

/// Wait between resolution attempts of a slot whose target is gone.
///
/// A measured probe of the transient state resolved every observed slot within
/// three attempts at this interval. The wait is bounded, so a descriptor that
/// stays unresolvable still ends the scan as inconclusive.
#[cfg(not(target_os = "macos"))]
const DANGLING_SLOT_PAUSE: std::time::Duration = std::time::Duration::from_micros(200);

/// Classifies one descriptor slot against the target identity.
/// Returns None when the slot cannot be identified with certainty.
#[cfg(not(target_os = "macos"))]
fn slot_matches(
    descriptors: &rustix::fd::OwnedFd,
    slot: &str,
    device: u64,
    inode: u64,
) -> Option<bool> {
    let mut attempt = 1;
    loop {
        match rustix::fs::statat(descriptors, slot, rustix::fs::AtFlags::empty()) {
            // Linux exposes every descriptor as a symlink to the object it refers
            // to, so the link target already carries the real device and inode.
            Ok(stat) => return Some(stat.st_dev == device && stat.st_ino == inode),
            Err(error) => {
                if error != rustix::io::Errno::NOENT {
                    return None;
                }
                // The link target is gone. The descriptor is closed only when the
                // link itself is gone too.
                match rustix::fs::statat(descriptors, slot, rustix::fs::AtFlags::SYMLINK_NOFOLLOW) {
                    // The link exists but its target is gone. A descriptor closed
                    // concurrently leaves this state for a moment, so resolve the
                    // slot again before reporting an unknown identity.
                    Ok(_) if attempt < DANGLING_SLOT_ATTEMPTS => {
                        attempt += 1;
                        std::thread::sleep(DANGLING_SLOT_PAUSE);
                    }
                    // The state persists, so the identity of the descriptor stays
                    // unknown and the scan cannot be conclusive.
                    Ok(_) => return None,
                    Err(error) => return classify_missing_link(error),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::format_error;
    #[cfg(not(target_os = "macos"))]
    use std::path::Path;
    #[cfg(not(target_os = "macos"))]
    use std::sync::atomic::{AtomicBool, Ordering};
    #[cfg(not(target_os = "macos"))]
    use std::sync::{Arc, Condvar, Mutex};
    #[cfg(not(target_os = "macos"))]
    use std::time::Duration;

    #[test]
    fn descriptor_probe_does_not_block_on_a_fifo_without_writers() {
        use std::os::unix::fs::MetadataExt;

        let root = tempfile::tempdir().expect("fixture");
        let path = root.path().join("fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .expect("create fixture fifo");
        assert!(status.success(), "mkfifo command failed: {status}");
        let fifo = std::fs::File::from(
            rustix::fs::open(
                &path,
                rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK,
                rustix::fs::Mode::empty(),
            )
            .expect("nonblocking reader"),
        );
        let metadata = fifo.metadata().expect("fifo metadata");
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let result = super::descriptor_open_for(metadata.dev(), metadata.ino());
            drop(fifo);
            sender.send(result).expect("probe result");
        });
        let result = receiver.recv_timeout(std::time::Duration::from_secs(5));
        assert!(
            result.is_ok(),
            "metadata probing must complete without waiting for a writer"
        );
        assert_eq!(
            result.expect("probe result received"),
            Some(true),
            "the probe must detect the open FIFO descriptor"
        );
        worker.join().expect("probe worker");
    }

    #[test]
    fn descriptor_scan_reports_a_closed_descriptor_as_conclusive() {
        use std::os::unix::fs::MetadataExt;

        let root = tempfile::tempdir().expect("fixture");
        let path = root.path().join("closed");
        std::fs::write(&path, b"content").expect("fixture file");
        let metadata = std::fs::metadata(&path).expect("fixture metadata");
        assert_eq!(
            super::descriptor_open_for(metadata.dev(), metadata.ino()),
            Some(false),
            "a closed descriptor must be reported as closed, not as inconclusive"
        );
    }

    /// Runs workers that create and release descriptors, and stops them even
    /// when an assertion unwinds the test.
    ///
    /// The guard exists before the first spawn, so a failed spawn still stops
    /// and joins the workers that already started.
    #[cfg(not(target_os = "macos"))]
    struct DescriptorChurn {
        stop: Arc<AtomicBool>,
        progress: Arc<(Mutex<ChurnProgress>, Condvar)>,
        workers: Vec<std::thread::JoinHandle<()>>,
    }

    #[cfg(not(target_os = "macos"))]
    #[derive(Default)]
    struct ChurnProgress {
        ready_workers: usize,
        completed_rounds: u64,
        failure: Option<String>,
    }

    #[cfg(not(target_os = "macos"))]
    impl DescriptorChurn {
        /// Starts `workers` threads and waits for each to complete its first round.
        fn start(root: &Path, workers: usize) -> Self {
            let mut churn = Self {
                stop: Arc::new(AtomicBool::new(false)),
                progress: Arc::new((Mutex::new(ChurnProgress::default()), Condvar::new())),
                workers: Vec::with_capacity(workers),
            };
            for worker in 0..workers {
                let stop = Arc::clone(&churn.stop);
                let progress = Arc::clone(&churn.progress);
                let root = root.to_path_buf();
                churn.workers.push(std::thread::spawn(move || {
                    let (state, changed) = &*progress;
                    let mut round = 0_u64;
                    while !stop.load(Ordering::Relaxed) {
                        round += 1;
                        // The directory name only uses loop counters, so the
                        // worker never builds a path from outside input.
                        let directory = root.join(format!("{worker}-{round}"));
                        let outcome = (|| -> std::io::Result<()> {
                            std::fs::create_dir_all(&directory)?;
                            let _file = std::fs::File::create(directory.join("x"))?;
                            let _socket = std::os::unix::net::UnixStream::pair()?;
                            std::fs::remove_dir_all(&directory)
                        })();
                        let mut state = state.lock().expect("churn progress");
                        if let Err(error) = outcome {
                            state.failure.get_or_insert_with(|| {
                                format!(
                                    "worker={worker} round={round} errno={:?}",
                                    error.raw_os_error()
                                )
                            });
                            changed.notify_one();
                            return;
                        }
                        state.completed_rounds += 1;
                        if round == 1 {
                            state.ready_workers += 1;
                        }
                        changed.notify_one();
                    }
                }));
            }
            churn.wait_for(
                |state| state.ready_workers == workers,
                "every churn worker must complete its first round",
            );
            churn
        }

        fn wait_for(&self, reached: impl Fn(&ChurnProgress) -> bool, message: &str) {
            let (state, changed) = &*self.progress;
            let (state, _) = changed
                .wait_timeout_while(
                    state.lock().expect("churn progress"),
                    Duration::from_secs(5),
                    |state| state.failure.is_none() && !reached(state),
                )
                .expect("churn progress");
            let reached = reached(&state);
            let failure = state.failure.clone();
            drop(state);
            assert!(failure.is_none(), "churn worker failed: {failure:?}");
            assert!(reached, "{message}");
        }

        fn completed_rounds(&self) -> u64 {
            self.progress
                .0
                .lock()
                .expect("churn progress")
                .completed_rounds
        }

        /// Stops every worker, joins it, and returns the first reported failure.
        fn finish(mut self) -> Option<String> {
            self.stop();
            self.progress
                .0
                .lock()
                .expect("churn progress")
                .failure
                .take()
        }

        /// Stops and joins every worker without inspecting the failures.
        fn stop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            for worker in self.workers.drain(..) {
                worker.join().expect("descriptor churn worker");
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    impl Drop for DescriptorChurn {
        fn drop(&mut self) {
            self.stop();
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn descriptor_scan_stays_conclusive_while_descriptors_close_concurrently() {
        use std::os::unix::fs::MetadataExt;

        // Another thread can close a descriptor between the directory snapshot
        // and the per-slot lookup, so the descriptor directory lists an entry
        // whose target is already gone. That transient state must not turn the
        // whole scan inconclusive, because the exporter then cannot prove that
        // no descriptor points into a published directory.
        let workspace = tempfile::tempdir().expect("churn workspace");
        let churn = DescriptorChurn::start(workspace.path(), 4);
        let root = tempfile::tempdir().expect("fixture");
        let path = root.path().join("closed");
        std::fs::write(&path, b"content").expect("fixture file");
        let metadata = std::fs::metadata(&path).expect("fixture metadata");
        for attempt in 0..32 {
            assert_eq!(
                super::descriptor_open_for(metadata.dev(), metadata.ino()),
                Some(false),
                "a concurrent descriptor close must not make scan attempt {attempt} inconclusive"
            );
            // Keep the remaining scans in the batch until churn has advanced.
            if attempt == 0 {
                let completed_after_first_scan = churn.completed_rounds();
                churn.wait_for(
                    |state| state.completed_rounds > completed_after_first_scan,
                    "at least one churn round must complete during the scan batch",
                );
            }
        }
        let failure = churn.finish();
        assert!(failure.is_none(), "churn worker failed: {failure:?}");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_write_only_descriptor_of_the_target_is_reported_as_open() {
        use std::os::unix::fs::MetadataExt;

        let root = tempfile::tempdir().expect("fixture");
        let path = root.path().join("write-only");
        std::fs::write(&path, b"content").expect("fixture file");
        let metadata = std::fs::metadata(&path).expect("fixture metadata");
        // A write-only descriptor cannot be reopened for reading, so the scan
        // must reopen it for writing to verify the device of the target.
        let descriptor = std::fs::File::from(
            rustix::fs::open(
                &path,
                rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            )
            .expect("write-only descriptor"),
        );
        assert_eq!(
            super::descriptor_open_for(metadata.dev(), metadata.ino()),
            Some(true),
            "a write-only descriptor of the target must be detected as open"
        );
        drop(descriptor);
    }

    #[test]
    fn an_unverified_slot_with_the_same_inode_stays_inconclusive() {
        assert_eq!(
            super::classify_unverified_device(42, 42),
            None,
            "an equal inode on an unverified device does not prove that the slot is the target"
        );
        assert_eq!(
            super::classify_unverified_device(42, 43),
            Some(false),
            "a different inode proves that the slot refers to a different object"
        );
    }

    #[test]
    fn a_missing_link_proves_that_the_descriptor_is_closed() {
        assert_eq!(
            super::classify_missing_link(rustix::io::Errno::NOENT),
            Some(false),
            "a missing link proves that the descriptor is closed"
        );
    }

    #[test]
    fn a_lookup_failure_that_is_not_an_absence_keeps_the_scan_inconclusive() {
        for error in [
            rustix::io::Errno::ACCESS,
            rustix::io::Errno::NOMEM,
            rustix::io::Errno::IO,
        ] {
            assert_eq!(
                super::classify_missing_link(error),
                None,
                "a lookup failure that is not an absence does not prove that the descriptor is closed"
            );
        }
    }

    #[test]
    fn diagnostics_include_operation_and_errno_without_error_payloads() {
        let native = std::io::Error::from_raw_os_error(13);
        assert_eq!(
            format_error("publish.rename_noreplace", &native),
            "[c1-fs-test] operation=publish.rename_noreplace errno=Some(13)"
        );
        let sensitive = std::io::Error::other("/private/sensitive/model: secret payload");
        assert_eq!(
            format_error("publish.pre_sync", &sensitive),
            "[c1-fs-test] operation=publish.pre_sync errno=None"
        );
    }

    #[test]
    fn an_inconclusive_scan_reports_the_slot_count_without_paths() {
        assert_eq!(
            super::format_scan_inconclusive(7),
            "[c1-fs-test] operation=descriptor.scan_inconclusive slots=7"
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn descriptor_scan_stays_conclusive_with_a_socket_descriptor_open() {
        use std::os::unix::fs::MetadataExt;

        // A socket descriptor reports a negative device identifier on this
        // platform. The scan must still classify it instead of giving up,
        // because the process always holds sockets open.
        let (_left, _right) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let root = tempfile::tempdir().expect("fixture");
        let path = root.path().join("closed");
        std::fs::write(&path, b"content").expect("fixture file");
        let metadata = std::fs::metadata(&path).expect("fixture metadata");
        assert_eq!(
            super::descriptor_open_for(metadata.dev(), metadata.ino()),
            Some(false),
            "an open socket descriptor must not make the scan inconclusive"
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn the_widened_device_matches_the_standard_library_device() {
        use std::os::unix::fs::MetadataExt;

        let root = tempfile::tempdir().expect("fixture");
        let path = root.path().join("file");
        std::fs::write(&path, b"content").expect("fixture file");
        let metadata = std::fs::metadata(&path).expect("fixture metadata");
        let file = std::fs::File::open(&path).expect("open fixture");
        let stat = rustix::fs::fstat(&file).expect("fstat fixture");
        assert_eq!(
            super::widen_device(stat.st_dev),
            metadata.dev(),
            "the widened device must match the device of the standard library"
        );
    }
}
