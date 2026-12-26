//! Calls paired controllers one after another until they answer.

use std::{
    sync::mpsc::{Receiver, Sender, channel},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::bluez::Controller;

pub struct Caller {
    attempt: Option<JoinHandle<()>>,
    not_before: Instant,
    next: usize,
    hinted: bool,
    verbose: bool,
    errors: (Sender<String>, Receiver<String>),
}

impl Caller {
    pub fn new(verbose: bool) -> Self {
        Self {
            attempt: None,
            not_before: Instant::now(),
            next: 0,
            hinted: false,
            verbose,
            errors: channel(),
        }
    }

    /// Starts over with this controller after a pause.
    pub fn prefer(&mut self, index: usize, pause: Duration) {
        self.next = index;
        self.not_before = Instant::now() + pause;
        self.hinted = false;
    }

    /// Call regularly with the controllers that are not connected.
    pub fn poll(&mut self, controllers: &[Controller], offline: &[usize]) {
        for error in self.errors.1.try_iter() {
            if self.verbose {
                println!("  Connection attempt failed: {error}");
            }
            if !self.hinted {
                println!("  No answer yet. If the controller is already on, turn it off and on.");
                self.hinted = true;
            }
        }
        if self.attempt.as_ref().is_some_and(|a| a.is_finished()) {
            self.attempt = None;
            self.not_before = self.not_before.max(Instant::now() + Duration::from_secs(2));
        }
        if self.attempt.is_some() || Instant::now() < self.not_before {
            return;
        }
        let Some(index) = next_target(offline, self.next) else {
            return;
        };
        self.next = index + 1;
        // Connect can block for several seconds; a separate thread keeps Ctrl+C responsive.
        let (connect, errors) = (controllers[index].connector(), self.errors.0.clone());
        self.attempt = Some(thread::spawn(move || {
            if let Err(e) = connect() {
                let _ = errors.send(e.to_string());
            }
        }));
    }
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
    use super::next_target;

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
}
