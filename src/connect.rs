//! Calls paired controllers one after another until they answer.

use std::{
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::bluez::Controller;

pub struct Caller {
    /// Controller being called and the call, which returns the error if it failed.
    attempt: Option<(usize, JoinHandle<Option<String>>)>,
    not_before: Instant,
    next: usize,
    hinted: bool,
    verbose: bool,
    /// Time between two calls.
    pub pause: Duration,
    /// Whether to tell the user what to do when nobody answers.
    pub hints: bool,
}

impl Caller {
    pub fn new(verbose: bool) -> Self {
        Self {
            attempt: None,
            not_before: Instant::now(),
            next: 0,
            hinted: false,
            verbose,
            pause: Duration::from_secs(2),
            hints: true,
        }
    }

    /// Starts over with this controller after a pause.
    pub fn prefer(&mut self, index: usize, pause: Duration) {
        self.next = index;
        self.not_before = Instant::now() + pause;
        self.hinted = false;
    }

    /// Call as soon as possible.
    pub fn hurry(&mut self) {
        self.not_before = Instant::now();
    }

    /// The controller that is being called right now.
    pub fn calling(&self) -> Option<usize> {
        self.attempt.as_ref().map(|(index, _)| *index)
    }

    /// Returns the controller that just answered, if any.
    pub fn collect(&mut self) -> Option<usize> {
        let (index, attempt) = self.attempt.take_if(|(_, a)| a.is_finished())?;
        self.not_before = self.not_before.max(Instant::now() + self.pause);
        let error = attempt
            .join()
            .unwrap_or_else(|_| Some("the call crashed".into()));
        let Some(error) = error else {
            return Some(index);
        };
        if self.verbose {
            println!("  Connection attempt failed: {error}");
        }
        if self.hints && !self.hinted {
            println!("  No answer yet. If the controller is already on, turn it off and on.");
            self.hinted = true;
        }
        None
    }

    /// The controller to call now, if it is time for one.
    pub fn next(&self, offline: &[usize]) -> Option<usize> {
        if self.attempt.is_some() || Instant::now() < self.not_before {
            return None;
        }
        next_target(offline, self.next)
    }

    pub fn call(&mut self, index: usize, controller: &Controller) {
        self.next = index + 1;
        // Connect can block for several seconds; a separate thread keeps Ctrl+C responsive.
        let connect = controller.connector();
        let attempt = thread::spawn(move || connect().err().map(|e| e.to_string()));
        self.attempt = Some((index, attempt));
    }
}

/// Time between two calls. Calling keeps the radio busy for seconds, which other Bluetooth
/// devices and Wi-Fi can feel, so the background service holds back.
pub fn pause(background: bool, others_connected: bool, idle: Duration) -> Duration {
    Duration::from_secs(match (background, others_connected) {
        (false, _) => 2,
        (true, true) => 30,
        (true, false) if idle < Duration::from_secs(600) => 5,
        (true, false) => 15,
    })
}

/// The first offline controller from `next` on, wrapping around.
fn next_target(offline: &[usize], next: usize) -> Option<usize> {
    offline
        .iter()
        .find(|i| **i >= next)
        .or(offline.first())
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_offline_controller_gets_its_turn() {
        let offline = [0, 2, 3];
        let mut next = 0;
        let mut called = Vec::new();
        for _ in 0..4 {
            let index = next_target(&offline, next).unwrap();
            called.push(index);
            next = index + 1;
        }
        assert_eq!(called, [0, 2, 3, 0]);
        assert_eq!(next_target(&[], 0), None);
    }

    #[test]
    fn the_service_calls_less_often_when_it_would_disturb() {
        let (soon, late) = (Duration::from_secs(1), Duration::from_secs(3600));
        assert!(pause(false, true, late) < pause(true, false, soon));
        assert!(pause(true, false, soon) < pause(true, false, late));
        assert!(pause(true, false, late) < pause(true, true, soon));
    }
}
