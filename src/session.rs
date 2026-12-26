//! One stretch of play: from a controller connecting until it is gone.

use std::{
    os::unix::net::UnixStream,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use evdev::EventType;

use crate::{
    control,
    latency::Latency,
    mapping::Translator,
    pad::{Input, Output},
};

/// How often a waiting session checks whether to stop.
pub const TICK: Duration = Duration::from_millis(200);

#[derive(Debug, PartialEq, Eq)]
pub enum End {
    Stopped,
    Lost,
    /// Connected, but no input within the limit.
    Silent,
    /// Start again with the same controller, because its settings may have changed.
    Restart,
}

pub enum Command {
    Restart,
    /// Send raw input to a setup command instead of the virtual pad until it hangs up.
    Lend(UnixStream),
}

pub struct Session<'a> {
    pub name: &'a str,
    pub stop: &'a AtomicBool,
    pub silence_limit: Option<Duration>,
    pub commands: Receiver<Command>,
}

impl Session<'_> {
    pub fn forward(
        &self,
        input: &mut impl Input,
        output: &mut impl Output,
        translator: &mut Translator,
        latency: &mut Latency,
    ) -> Result<End> {
        let started = Instant::now();
        let mut received = false;
        let mut batch = Vec::with_capacity(16);
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return Ok(End::Stopped);
            }
            match self.commands.try_recv() {
                Ok(Command::Restart) => return Ok(End::Restart),
                Ok(Command::Lend(client)) => {
                    output.release()?;
                    return Ok(control::lend(input, client, self.stop));
                }
                Err(_) => {}
            }
            if !received && self.silence_limit.is_some_and(|l| started.elapsed() >= l) {
                return Ok(End::Silent);
            }
            let Ok(events) = input.read(TICK) else {
                return Ok(End::Lost);
            };
            for event in events {
                if event.event_type() != EventType::SYNCHRONIZATION {
                    if !received {
                        received = true;
                        println!("{}: receiving input, ready to play.", self.name);
                        // Linux only reports changes, so anything held before this point is missing.
                        for event in input.state().unwrap_or_default() {
                            translator.translate(event, &mut batch);
                        }
                    }
                    translator.translate(event, &mut batch);
                } else if !batch.is_empty() {
                    output.send(&batch)?;
                    batch.clear();
                    latency.record(event.timestamp());
                }
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::{collections::VecDeque, io};

    use evdev::{AbsoluteAxisCode as Abs, InputEvent};

    use super::*;
    use crate::{
        mapping::{Capabilities, neutral, tests::android_pad},
        profile::{PadType, Profile},
    };

    /// Plays back a script of reports, then disconnects.
    #[derive(Default)]
    pub struct SimulatedPad {
        pub reports: VecDeque<Vec<InputEvent>>,
        pub held: Vec<InputEvent>,
        pub stay_connected: bool,
        pub capabilities: Capabilities,
    }

    impl Input for SimulatedPad {
        fn read(&mut self, _: Duration) -> io::Result<Vec<InputEvent>> {
            match self.reports.pop_front() {
                Some(mut report) => {
                    report.push(InputEvent::new(EventType::SYNCHRONIZATION.0, 0, 0));
                    Ok(report)
                }
                None if self.stay_connected => {
                    std::thread::sleep(Duration::from_millis(1));
                    Ok(Vec::new())
                }
                None => Err(io::ErrorKind::NotConnected.into()),
            }
        }

        fn state(&self) -> io::Result<Vec<InputEvent>> {
            Ok(self.held.clone())
        }

        fn capabilities(&self) -> &Capabilities {
            &self.capabilities
        }
    }

    #[derive(Default)]
    struct RecordingPad(Vec<Vec<(u16, u16, i32)>>);

    impl Output for RecordingPad {
        fn send(&mut self, events: &[InputEvent]) -> io::Result<()> {
            let event = |e: &InputEvent| (e.event_type().0, e.code(), e.value());
            self.0.push(events.iter().map(event).collect());
            Ok(())
        }

        fn release(&mut self) -> io::Result<()> {
            self.send(&neutral(PadType::PlayStation.layout()))
        }
    }

    fn key(code: u16, value: i32) -> InputEvent {
        InputEvent::new(EventType::KEY.0, code, value)
    }

    fn axis(axis: Abs, value: i32) -> InputEvent {
        InputEvent::new(EventType::ABSOLUTE.0, axis.0, value)
    }

    fn play(input: &mut SimulatedPad, stop: bool) -> (End, RecordingPad) {
        let stop = AtomicBool::new(stop);
        let session = Session {
            name: "test",
            stop: &stop,
            silence_limit: Some(Duration::from_millis(20)),
            commands: std::sync::mpsc::channel().1,
        };
        let mut output = RecordingPad::default();
        let mut translator = Translator::new(&Profile::default(), &android_pad());
        let end = session
            .forward(input, &mut output, &mut translator, &mut Latency::default())
            .unwrap();
        (end, output)
    }

    #[test]
    fn reports_are_forwarded_until_the_controller_is_lost() {
        let mut pad = SimulatedPad {
            reports: [
                vec![key(0x130, 1), axis(Abs::ABS_X, 255)],
                vec![key(0x132, 1)],
                vec![key(0x130, 0)],
            ]
            .into(),
            ..Default::default()
        };
        let (end, output) = play(&mut pad, false);
        assert_eq!(end, End::Lost);
        // The C button of the second report has no counterpart, so nothing is sent for it.
        assert_eq!(
            output.0,
            [vec![(1, 0x130, 1), (3, 0, 32767)], vec![(1, 0x130, 0)]]
        );
    }

    #[test]
    fn a_stick_held_while_connecting_is_not_missed() {
        let mut pad = SimulatedPad {
            reports: [vec![key(0x130, 1)]].into(),
            held: vec![axis(Abs::ABS_Y, 0)],
            ..Default::default()
        };
        let (_, output) = play(&mut pad, false);
        assert_eq!(output.0, [vec![(3, 1, -32768), (1, 0x130, 1)]]);
    }

    #[test]
    fn a_silent_controller_is_noticed() {
        let mut pad = SimulatedPad {
            stay_connected: true,
            ..Default::default()
        };
        assert_eq!(play(&mut pad, false).0, End::Silent);
    }

    #[test]
    fn stopping_ends_the_session() {
        let mut pad = SimulatedPad {
            stay_connected: true,
            ..Default::default()
        };
        assert_eq!(play(&mut pad, true).0, End::Stopped);
    }

    #[test]
    fn commands_reach_a_running_session() {
        let (sender, commands) = std::sync::mpsc::channel();
        sender.send(Command::Restart).unwrap();
        let session = Session {
            name: "test",
            stop: &AtomicBool::new(false),
            silence_limit: None,
            commands,
        };
        let mut pad = SimulatedPad {
            stay_connected: true,
            ..Default::default()
        };
        let mut translator = Translator::new(&Profile::default(), &android_pad());
        let mut output = RecordingPad::default();
        let end = session.forward(
            &mut pad,
            &mut output,
            &mut translator,
            &mut Latency::default(),
        );
        assert_eq!(end.unwrap(), End::Restart);
    }

    #[test]
    fn everything_is_released_after_a_drop() {
        let mut output = RecordingPad::default();
        output.release().unwrap();
        let sent = &output.0[0];
        assert!(sent.contains(&(1, 0x130, 0)));
        assert!(sent.contains(&(3, 0, 128)), "sticks rest at 128");
    }
}
