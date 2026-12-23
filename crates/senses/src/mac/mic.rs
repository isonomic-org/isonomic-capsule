// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, StreamConfig};

use super::permission::{self, Access};
use crate::{End, Frame, FrameQueue, Framer, Mic, MicStream, Popped, SenseError};

/// An open microphone sends sound all the time, silence too. After this long
/// with nothing it has stopped.
const NOTHING_FOR: Duration = Duration::from_secs(2);
/// How often in one recording the microphone may change its format.
const MOST_REOPENS: u32 = 5;

/// The microphone chosen in the system's settings.
///
/// The app's bundle must say why it uses the microphone
/// (`NSMicrophoneUsageDescription`), or the system refuses it.
pub struct MacMic;

struct MacMicStream {
    /// Dropping it closes the microphone.
    stream: Option<cpal::Stream>,
    queue: Arc<FrameQueue>,
    reopens: u32,
    error: Option<SenseError>,
}

impl Mic for MacMic {
    fn open(&self) -> Result<Box<dyn MicStream>, SenseError> {
        // Without permission the system gives silence, not an error.
        match permission::microphone() {
            Access::Allowed => {}
            Access::NotAsked => return Err(SenseError::MicNotAsked),
            Access::NotAllowed => return Err(SenseError::MicNotAllowed),
        }
        let queue = Arc::new(FrameQueue::default());
        Ok(Box::new(MacMicStream {
            stream: Some(open(&queue)?),
            queue,
            reopens: 0,
            error: None,
        }))
    }
}

impl MicStream for MacMicStream {
    fn next(&mut self) -> Option<Frame> {
        while self.error.is_none() {
            let failed = match self.queue.pop(NOTHING_FOR) {
                Popped::Frame(frame) => return Some(frame),
                Popped::Nothing => SenseError::MicSilent,
                Popped::End(End::Failed(error)) => error,
                Popped::End(End::Reopen) => match self.reopen() {
                    Ok(()) => continue,
                    Err(error) => error,
                },
            };
            self.stream = None;
            self.error = Some(failed);
        }
        None
    }

    fn ready(&mut self) -> Option<Frame> {
        match self.queue.pop(Duration::ZERO) {
            Popped::Frame(frame) => Some(frame),
            Popped::End(End::Failed(error)) => {
                self.error = Some(error);
                None
            }
            Popped::End(End::Reopen) | Popped::Nothing => None,
        }
    }

    fn level(&self) -> u8 {
        self.queue.level()
    }

    fn error(&self) -> Option<SenseError> {
        self.error.clone()
    }

    fn lost(&self) -> u64 {
        self.queue.lost()
    }
}

impl MacMicStream {
    fn reopen(&mut self) -> Result<(), SenseError> {
        self.reopens += 1;
        if self.reopens > MOST_REOPENS {
            return Err(SenseError::MicLost);
        }
        // The old one first: two at once would mix their sound.
        self.stream = None;
        self.stream = Some(open(&self.queue)?);
        Ok(())
    }
}

fn open(queue: &Arc<FrameQueue>) -> Result<cpal::Stream, SenseError> {
    let device = cpal::default_host()
        .default_input_device()
        .ok_or(SenseError::NoMic)?;
    let config: StreamConfig = device.default_input_config().map_err(failed)?.into();
    let mut framer = Framer::new(config.sample_rate, config.channels);
    let frames = queue.clone();
    let ends = queue.clone();
    let stream = device
        .build_input_stream(
            config,
            move |sound: &[f32], _: &_| framer.push(sound, |frame| frames.push(frame)),
            move |error| match error.kind() {
                // The sound goes on.
                ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied | ErrorKind::Xrun => {}
                ErrorKind::StreamInvalidated => ends.end(End::Reopen),
                _ => ends.end(End::Failed(failed(error))),
            },
            None,
        )
        .map_err(failed)?;
    stream.play().map_err(failed)?;
    Ok(stream)
}

fn failed(error: cpal::Error) -> SenseError {
    match error.kind() {
        ErrorKind::DeviceNotAvailable => SenseError::MicLost,
        ErrorKind::DeviceBusy => SenseError::MicBusy,
        ErrorKind::PermissionDenied => SenseError::MicNotAllowed,
        _ => SenseError::MicFailed(error.to_string()),
    }
}
