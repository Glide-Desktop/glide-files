use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Progress {
    pub bytes: u64,
    pub total_bytes: u64,
    pub items: usize,
    pub total_items: usize,
    pub current: Option<String>,
}

impl Progress {
    #[must_use]
    pub fn fraction(&self) -> f32 {
        if self.total_bytes > 0 {
            (self.bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0) as f32
        } else if self.total_items > 0 {
            (self.items as f64 / self.total_items as f64).clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Meter {
    last: Option<(Instant, u64)>,
    rate: f64,
    paused: bool,
}

impl Meter {
    const WINDOW: Duration = Duration::from_millis(400);

    pub fn sample(&mut self, bytes: u64, now: Instant) {
        if self.paused {
            return;
        }
        let Some((at, before)) = self.last else {
            self.last = Some((now, bytes));
            return;
        };
        let elapsed = now.saturating_duration_since(at);
        if elapsed < Self::WINDOW {
            return;
        }
        let current = bytes.saturating_sub(before) as f64 / elapsed.as_secs_f64();
        self.rate = if self.rate > 0.0 { self.rate * 0.6 + current * 0.4 } else { current };
        self.last = Some((now, bytes));
    }

    pub fn pause(&mut self, paused: bool) {
        self.paused = paused;
        self.last = None;
    }

    #[must_use]
    pub const fn is_paused(&self) -> bool {
        self.paused
    }

    #[must_use]
    pub fn rate(&self) -> Option<f64> {
        (!self.paused && self.rate >= 1.0).then_some(self.rate)
    }

    #[must_use]
    pub fn eta(&self, remaining: u64) -> Option<Duration> {
        self.rate().map(|rate| Duration::from_secs_f64(remaining as f64 / rate))
    }
}
