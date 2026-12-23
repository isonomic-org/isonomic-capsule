// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::frames::{level, FRAME_MS};
use crate::{Frame, SenseError};

/// How much sound may wait to be taken: a minute.
const CAPACITY: usize = 60_000 / FRAME_MS as usize;

/// Frames on their way from the system's sound thread to whoever listens.
/// Holds a minute; past that the oldest go and are counted, so a slow reader
/// never grows the memory and never stops the sound.
pub struct FrameQueue {
    state: Mutex<State>,
    changed: Condvar,
    level: AtomicU8,
}

struct State {
    frames: VecDeque<Frame>,
    lost: u64,
    end: Option<End>,
}

/// Why no more frames come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The microphone changed how it sends sound (a headset that switched to
    /// its call mode, say) and must be opened again.
    Reopen,
    Failed(SenseError),
}

/// What [`FrameQueue::pop`] gives. It is handed over and never kept, so its
/// size costs nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Popped {
    Frame(Frame),
    End(End),
    /// Nothing came in the time given.
    Nothing,
}

impl Default for FrameQueue {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                // All of it now: the sound thread should not ask for memory.
                frames: VecDeque::with_capacity(CAPACITY),
                lost: 0,
                end: None,
            }),
            changed: Condvar::new(),
            level: AtomicU8::new(0),
        }
    }
}

impl FrameQueue {
    pub fn push(&self, frame: Frame) {
        self.level.store(level(&frame), Ordering::Relaxed);
        let mut state = self.locked();
        if state.frames.len() == CAPACITY {
            state.frames.pop_front();
            state.lost += 1;
        }
        state.frames.push_back(frame);
        drop(state);
        self.changed.notify_one();
    }

    /// No more frames will come. The first reason stays, unless a failure
    /// follows a request to open again.
    pub fn end(&self, end: End) {
        let mut state = self.locked();
        if matches!(state.end, None | Some(End::Reopen)) {
            state.end = Some(end);
        }
        drop(state);
        self.changed.notify_one();
    }

    /// The next frame, waiting up to `wait` for one. Frames that came before
    /// the end are given before it.
    pub fn pop(&self, wait: Duration) -> Popped {
        let (mut state, _) = self
            .changed
            .wait_timeout_while(self.locked(), wait, |state| {
                state.frames.is_empty() && state.end.is_none()
            })
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(frame) = state.frames.pop_front() {
            return Popped::Frame(frame);
        }
        match &state.end {
            // Taken: after opening again, frames come once more.
            Some(End::Reopen) => {
                state.end = None;
                Popped::End(End::Reopen)
            }
            Some(end) => Popped::End(end.clone()),
            None => Popped::Nothing,
        }
    }

    pub fn level(&self) -> u8 {
        self.level.load(Ordering::Relaxed)
    }

    pub fn lost(&self) -> u64 {
        self.locked().lost
    }

    fn locked(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FRAME_SAMPLES;

    fn frame(value: i16) -> Frame {
        Frame {
            samples: [value; FRAME_SAMPLES],
        }
    }

    #[test]
    fn frames_come_in_order_and_before_the_end() {
        let queue = FrameQueue::default();
        queue.push(frame(1));
        queue.push(frame(2));
        queue.end(End::Failed(SenseError::MicLost));
        queue.end(End::Failed(SenseError::NoMic));
        assert_eq!(queue.pop(Duration::ZERO), Popped::Frame(frame(1)));
        assert_eq!(queue.pop(Duration::ZERO), Popped::Frame(frame(2)));
        for _ in 0..2 {
            let end = Popped::End(End::Failed(SenseError::MicLost));
            assert_eq!(queue.pop(Duration::ZERO), end, "the first reason stays");
        }
    }

    #[test]
    fn opening_again_is_asked_once_and_frames_go_on() {
        let queue = FrameQueue::default();
        queue.end(End::Reopen);
        assert_eq!(queue.pop(Duration::ZERO), Popped::End(End::Reopen));
        assert_eq!(queue.pop(Duration::ZERO), Popped::Nothing);
        queue.push(frame(3));
        assert_eq!(queue.pop(Duration::ZERO), Popped::Frame(frame(3)));
    }

    #[test]
    fn a_slow_reader_loses_the_oldest_and_can_tell() {
        let queue = FrameQueue::default();
        for i in 0..CAPACITY + 5 {
            queue.push(frame(i as i16));
        }
        assert_eq!(queue.lost(), 5);
        assert_eq!(queue.pop(Duration::ZERO), Popped::Frame(frame(5)));
    }

    #[test]
    fn a_waiting_reader_is_woken() {
        let queue = FrameQueue::default();
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| queue.pop(Duration::MAX));
            queue.push(frame(9_000));
            assert_eq!(reader.join().unwrap(), Popped::Frame(frame(9_000)));
        });
        assert!(queue.level() > 0);
    }
}
