//! The server's keeper of generated waveforms (RS-44d, EA-8): one thread, `ezsdr-keeper`, writes each waveform the Kernel hands over as a file in the Session directory and answers the Kernel.
//! It reads no clock and holds no map, and a Run's record depends on when it runs only when a keeper is silent past the stepped wait's bound or step 5's deadline in this or an earlier Run sharing it, or fails a write (RS-42, RS-44d).
//!
//! A file is written in place: its final name `generated-<m>.cf32` is created with `create_new`, which refuses an existing name, the bytes are written through that handle, and only then is the file
//! reported. Nothing is renamed or replaced at any moment, so a file this attempt did not create is never touched: a file already at the name makes that attempt fail and is left alone, and a failure
//! removes the path only while it is still the file the attempt created (same device and inode as the open handle, which the attempt keeps open until it has answered, so the inode cannot be reused).
//! `m` advances at every attempt, so a name is never reused and a number may be missing from the directory (EA-8a). A crash leaves a partial `generated-<m>.cf32` that no Manifest names. The keeper holds
//! at most `GENERATED_KEEP_UNWRITTEN_BYTES` of offered, unanswered bytes across all its Runs: an offer past that is answered `failed` at once (RS-44d).

use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

use ezsdr_kernel::coordinator::GENERATED_KEEP_UNWRITTEN_BYTES;
use ezsdr_kernel::module_api::{KeptWaveform, WaveformKeeper};

/// Where the channel's sender is: not made until the first offer, then the thread's feed, then gone for good.
enum Feed {
    Idle,
    Running(Sender<KeptWaveform>),
    Closed,
}

/// A hook given an attempt's number and its final path.
#[cfg(feature = "test-support")]
pub type PathHook = Box<dyn Fn(u64, &Path) + Send + Sync>;

/// Seams of the keeper's tests (feature `test-support`): a hook after the write, one just before `written`, the end of each attempt and of the thread, and the bound on the bytes the keeper holds. A default
/// build has the same calls, which do nothing, and the Kernel's bound.
#[cfg(feature = "test-support")]
pub struct Seam {
    /// Called with `m` on the keeper's thread after the write and before `before_written`; an error is the attempt's failure.
    pub between: Box<dyn Fn(u64) -> io::Result<()> + Send + Sync>,
    /// Called with `m` and the final path once the file is complete, immediately before `written`.
    pub before_written: PathHook,
    /// Called with `m` after the attempt was answered and any file it must not leave was removed.
    pub done: Box<dyn Fn(u64) + Send + Sync>,
    /// Called as the thread ends.
    pub exited: Box<dyn Fn() + Send + Sync>,
    /// The most bytes the keeper holds offered and unanswered, across every Run of the server.
    pub unwritten_bound: u64,
}

#[cfg(feature = "test-support")]
impl Seam {
    fn between(&self, m: u64) -> io::Result<()> {
        (self.between)(m)
    }
    fn before_written(&self, m: u64, path: &Path) {
        (self.before_written)(m, path)
    }
    fn done(&self, m: u64) {
        (self.done)(m)
    }
    fn exited(&self) {
        (self.exited)()
    }
    fn unwritten_bound(&self) -> u64 {
        self.unwritten_bound
    }
}

#[cfg(feature = "test-support")]
impl Default for Seam {
    fn default() -> Seam {
        Seam { between: Box::new(|_| Ok(())), before_written: Box::new(|_, _| {}), done: Box::new(|_| {}), exited: Box::new(|| {}), unwritten_bound: GENERATED_KEEP_UNWRITTEN_BYTES }
    }
}

#[cfg(not(feature = "test-support"))]
#[derive(Default)]
pub(crate) struct Seam;

#[cfg(not(feature = "test-support"))]
impl Seam {
    fn between(&self, _m: u64) -> io::Result<()> {
        Ok(())
    }
    fn before_written(&self, _m: u64, _path: &Path) {}
    fn done(&self, _m: u64) {}
    fn exited(&self) {}
    fn unwritten_bound(&self) -> u64 {
        GENERATED_KEEP_UNWRITTEN_BYTES
    }
}

/// The keeper a [`crate::Server`] gives its Runs (EA-8): the Session directory it writes into, the feed of its thread, and the bytes it holds offered and unanswered across every Run.
pub struct FileKeeper {
    dir: PathBuf,
    feed: Mutex<Feed>,
    seam: Arc<Seam>,
    held: Arc<AtomicU64>,
}

impl FileKeeper {
    pub(crate) fn new(dir: PathBuf, seam: Arc<Seam>) -> FileKeeper {
        FileKeeper { dir, feed: Mutex::new(Feed::Idle), seam, held: Arc::default() }
    }

    /// Stops taking offers: the thread writes what it already has and ends. Never waits for it, so a write stuck on a disk cannot hold the server's exit (EA-8).
    pub(crate) fn close(&self) {
        *self.feed.lock().unwrap_or_else(|e| e.into_inner()) = Feed::Closed;
    }
}

impl WaveformKeeper for FileKeeper {
    fn offer(&self, kept: KeptWaveform) {
        // The bytes held across every Run are bounded: a Run whose step 5 gave up leaves its offer here, and the next Run's allowance must not add to it (RS-44d). Refused at once, never queued.
        let size = kept.bytes().len() as u64;
        let bound = self.seam.unwritten_bound();
        // Reserved in one step, so the count never passes the bound, even briefly; a keeper already at the bound refuses every offer, an empty one included.
        // `fetch_update` is deprecated for `try_update`, which is newer than the crate's MSRV (1.85).
        #[allow(deprecated)]
        let reserved = self.held.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |held| held.checked_add(size).filter(|total| *total <= bound && held < bound));
        if let Err(before) = reserved {
            return kept.failed(format!("EA-8: the keeper is {before} bytes behind (bound {bound})"));
        }
        // What could not be queued is answered (a drop is a failed write) with the feed unlocked, since that calls into the Kernel.
        let unsent = {
            let mut feed = self.feed.lock().unwrap_or_else(|e| e.into_inner());
            if let Feed::Idle = *feed {
                let (sender, receiver) = channel::<KeptWaveform>();
                let (dir, seam, held) = (self.dir.clone(), self.seam.clone(), self.held.clone());
                let started = std::thread::Builder::new().name("ezsdr-keeper".to_owned()).spawn(move || {
                    let _exit = ExitGuard(seam.clone());
                    for (m, kept) in receiver.into_iter().enumerate() {
                        keep(&dir, m as u64, kept, &seam, &held);
                    }
                });
                match started {
                    Ok(_) => *feed = Feed::Running(sender),
                    Err(error) => {
                        drop(feed);
                        self.held.fetch_sub(size, Ordering::SeqCst);
                        return kept.failed(format!("EA-8: the keeper's thread did not start: {error}"));
                    }
                }
            }
            match &*feed {
                Feed::Running(sender) => sender.send(kept).err().map(|refused| refused.0),
                _ => Some(kept),
            }
        };
        if unsent.is_some() {
            self.held.fetch_sub(size, Ordering::SeqCst);
        }
        drop(unsent);
    }
}

/// Reports the thread's end to the test seam, even if a write unwinds.
struct ExitGuard(Arc<Seam>);

impl Drop for ExitGuard {
    fn drop(&mut self) {
        self.0.exited();
    }
}

/// One attempt, number `m`: write the file, report it; on an error remove only what this attempt made and report the failure. The bytes stop counting as held just before the answer, which is what lets
/// the next offer in.
fn keep(dir: &Path, m: u64, kept: KeptWaveform, seam: &Seam, held: &AtomicU64) {
    let path = dir.join(format!("generated-{m}.cf32"));
    let size = kept.bytes().len() as u64;
    match write(&path, kept.bytes(), m, seam) {
        Ok(file) => {
            seam.before_written(m, &path);
            held.fetch_sub(size, Ordering::SeqCst);
            // `false`: the Manifest was assembled without it, so nothing may list it and the file goes (RS-44d), unless the path is no longer our file.
            if !kept.written(format!("file://{}", path.display())) {
                remove_if_ours(&path, &file);
            }
        }
        Err(error) => {
            held.fetch_sub(size, Ordering::SeqCst);
            kept.failed(format!("EA-8: {error}"));
        }
    }
    seam.done(m);
}

/// Creates `path` (`create_new` refuses a name that is already there, so a file this attempt did not create is never touched) and writes the bytes through the handle, which it returns still open. A failure
/// removes the path only if it is still our file.
fn write(path: &Path, bytes: &[u8], m: u64, seam: &Seam) -> io::Result<File> {
    let at = |error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", path.display()));
    let mut file = File::options().write(true).create_new(true).open(path).map_err(at)?;
    let done = file.write_all(bytes).and_then(|()| seam.between(m));
    match done {
        Ok(()) => Ok(file),
        Err(error) => {
            remove_if_ours(path, &file);
            Err(at(error))
        }
    }
}

/// Removes `path` if it is the file `ours` (same device and inode; `ours` stays open, so the inode is not reused). A file put there by anyone else is left alone.
fn remove_if_ours(path: &Path, ours: &File) {
    let same = |a: &std::fs::Metadata, b: &std::fs::Metadata| (a.dev(), a.ino()) == (b.dev(), b.ino());
    if let (Ok(mine), Ok(there)) = (ours.metadata(), std::fs::symlink_metadata(path)) {
        if same(&mine, &there) {
            let _ = std::fs::remove_file(path);
        }
    }
}
