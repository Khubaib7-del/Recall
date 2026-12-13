//! Bounded concurrent draining of a child's stdout and stderr.
//!
//! A child that fills one pipe while the parent reads only the other blocks
//! forever, so each stream gets its own reader thread. Buffers are capped:
//! the bytes kept are bounded, while the total is still counted so a receipt
//! can say how much was produced. The reader shares its buffer, so a caller
//! can recover what was read even when a descendant keeps the pipe open past
//! the child's exit.

use std::io::Read;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const CHUNK: usize = 16 * 1024;

/// Byte cap for one stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrainLimits {
    pub cap: u64,
}

/// What one stream produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Drained {
    /// Bytes kept, never more than the cap.
    pub bytes: Vec<u8>,
    /// Bytes read in total, including the ones not kept.
    pub total: u64,
    /// Whether the cap or a read error cut the stream short.
    pub truncated: bool,
}

impl Drained {
    pub fn empty() -> Self {
        Self::default()
    }
}

/// Read one pipe to EOF (or the cap), appending into shared state.
///
/// A read error is treated as the end of the stream and marks it truncated:
/// the result may be incomplete, and no caller may claim it complete.
pub fn drain_bounded(mut pipe: impl Read, limits: DrainLimits, shared: &Mutex<Drained>) {
    let mut buffer = [0u8; CHUNK];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => return,
            Ok(read) => {
                let mut state = shared
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state.total += read as u64;
                let room = limits.cap.saturating_sub(state.bytes.len() as u64);
                let keep = (room.min(read as u64)) as usize;
                state.bytes.extend_from_slice(&buffer[..keep]);
                if keep < read {
                    state.truncated = true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                let mut state = shared
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state.truncated = true;
                return;
            }
        }
    }
}

/// One detached reader thread plus the buffer it fills.
pub struct DrainHandle {
    shared: Arc<Mutex<Drained>>,
    done: mpsc::Receiver<()>,
    join: std::thread::JoinHandle<()>,
}

impl DrainHandle {
    /// Start reading `pipe` (or finish immediately when there is none).
    pub fn spawn<R: Read + Send + 'static>(pipe: Option<R>, limits: DrainLimits) -> Self {
        let shared = Arc::new(Mutex::new(Drained::empty()));
        let (done_sender, done) = mpsc::channel();
        let worker = Arc::clone(&shared);
        let join = std::thread::spawn(move || {
            if let Some(pipe) = pipe {
                drain_bounded(pipe, limits, &worker);
            }
            done_sender.send(()).ok();
        });
        Self { shared, done, join }
    }

    /// Wait at most `grace` for EOF, then snapshot the buffer.
    ///
    /// A reader still blocked after the grace period (a surviving descendant
    /// holding the pipe) is detached: it keeps draining into a buffer nobody
    /// reads and ends when the last writer closes the pipe. The snapshot holds
    /// everything read so far.
    pub fn finish(self, grace: Duration) -> Drained {
        let _ = self.done.recv_timeout(grace);
        let snapshot = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if self.join.is_finished() {
            self.join.join().ok();
        }
        snapshot
    }
}
