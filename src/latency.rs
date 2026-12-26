//! Measures the time this tool adds: from the kernel receiving input to the virtual pad sending it.

use std::time::{Duration, SystemTime};

const LIMIT: usize = 200_000;

#[derive(Default)]
pub struct Latency(Vec<Duration>);

impl Latency {
    pub fn record(&mut self, received: SystemTime) {
        if self.0.len() < LIMIT
            && let Ok(elapsed) = received.elapsed()
        {
            self.0.push(elapsed);
        }
    }

    pub fn summary(&mut self) -> Option<String> {
        self.0.sort_unstable();
        let last = self.0.len().checked_sub(1)?;
        let ms = |i: usize| self.0[i].as_secs_f64() * 1000.0;
        Some(format!(
            "Added latency: median {:.3} ms, 99% under {:.3} ms, max {:.3} ms ({} samples)",
            ms(last / 2),
            ms(last * 99 / 100),
            ms(last),
            last + 1
        ))
    }
}
