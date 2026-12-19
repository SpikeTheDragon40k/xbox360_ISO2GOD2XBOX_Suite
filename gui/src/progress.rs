//! Shared progress counters and pause/cancel flags for background work.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Progress of one running task, written by a worker thread and read by the UI.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    phase: Mutex<String>,
    started: Mutex<Option<Instant>>,
}

impl Progress {
    pub fn start(&self, phase: &str, total: u64) {
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
        *self.phase.lock().unwrap() = phase.to_string();
        *self.started.lock().unwrap() = Some(Instant::now());
    }
    pub fn set_phase(&self, phase: &str) {
        *self.phase.lock().unwrap() = phase.to_string();
    }
    pub fn add(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
    }
    pub fn phase(&self) -> String {
        self.phase.lock().unwrap().clone()
    }
    pub fn fraction(&self) -> f32 {
        let t = self.total.load(Ordering::Relaxed);
        if t == 0 {
            0.0
        } else {
            (self.done.load(Ordering::Relaxed) as f64 / t as f64).min(1.0) as f32
        }
    }
    /// Average bytes per second since the phase started.
    pub fn speed(&self) -> f64 {
        let el = self
            .started
            .lock()
            .unwrap()
            .map(|s| s.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        if el < 0.5 {
            0.0
        } else {
            self.done.load(Ordering::Relaxed) as f64 / el
        }
    }
    pub fn eta(&self) -> Option<Duration> {
        let s = self.speed();
        if s <= 0.0 {
            return None;
        }
        let left = self
            .total
            .load(Ordering::Relaxed)
            .saturating_sub(self.done.load(Ordering::Relaxed));
        Some(Duration::from_secs_f64(left as f64 / s))
    }
}

/// Pause / cancel switches for one job.
#[derive(Default)]
pub struct Control {
    pub cancel: AtomicBool,
    pub pause: AtomicBool,
}

impl Control {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn paused(&self) -> bool {
        self.pause.load(Ordering::Relaxed)
    }
    /// Block while paused; return an error if cancelled.
    pub fn checkpoint(&self) -> io::Result<()> {
        while self.paused() && !self.cancelled() {
            std::thread::sleep(Duration::from_millis(150));
        }
        if self.cancelled() {
            // Not ErrorKind::Interrupted: read_to_end and io::copy retry on that.
            return Err(io::Error::other("cancelled"));
        }
        Ok(())
    }
}

/// Wraps a reader, counting bytes into a [`Progress`] and honouring a [`Control`].
pub struct Tracked<'a, R> {
    pub inner: R,
    pub progress: &'a Progress,
    pub control: &'a Control,
}

impl<R: Read> Read for Tracked<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.control.checkpoint()?;
        let n = self.inner.read(buf)?;
        self.progress.add(n as u64);
        Ok(n)
    }
}

impl<R: Seek> Seek for Tracked<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

pub fn human_bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

pub fn human_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}
