// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The ears: speech cut into pieces while the person speaks, each piece
//! turned into words at once, so little is left to do when the key comes up.

use harness_senses::dictate::join;
use harness_senses::transcript::{Assembler, Dropped, HeardSegment, Segment, Source};
use isonomic_speech::{Listener, SegmentRules, Speech, SpeechError, SpeechModels};

use crate::dictation::Ears;

/// A stretch of sound with speech in it. Times count from the first sample.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub start_ms: u64,
    pub end_ms: u64,
    pub sound: Vec<f32>,
}

/// What the ears need of the speech models. The real one is [`Models`].
pub trait Runner: Send {
    /// The pieces this sound completed.
    fn cut(&mut self, sound: &[f32]) -> Result<Vec<Piece>, String>;
    /// The sound is over: what was still being said. The next sound starts
    /// a new dictation.
    fn end(&mut self) -> Vec<Piece>;
    fn words(&mut self, sound: &[f32]) -> Result<String, String>;
}

/// Gives the pieces' text one to a line, as the rules that clean it need.
pub struct Hearing<R> {
    runner: R,
    language: String,
    assembler: Assembler,
    said: Vec<Segment>,
}

impl<R: Runner> Hearing<R> {
    pub fn new(runner: R, language: &str) -> Self {
        Self {
            runner,
            language: language.into(),
            assembler: Assembler::default(),
            said: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn runner(&self) -> &R {
        &self.runner
    }

    fn take(&mut self, pieces: Vec<Piece>) -> Result<(), String> {
        for piece in pieces {
            let text = self.runner.words(&piece.sound)?;
            self.said.extend(self.assembler.take(HeardSegment {
                source: Source::Mic,
                start_ms: piece.start_ms,
                end_ms: piece.end_ms,
                text,
                language: Some(self.language.clone()),
            }));
        }
        Ok(())
    }
}

impl<R: Runner> Ears for Hearing<R> {
    fn feed(&mut self, sound: &[f32]) -> Result<(), String> {
        let pieces = self.runner.cut(sound)?;
        self.take(pieces)
    }

    fn finish(&mut self) -> Result<String, String> {
        let pieces = self.runner.end();
        let taken = self.take(pieces);
        let text = join(&self.said);
        let dropped = self.assembler.dropped();
        self.forget();
        taken?;
        if dropped != Dropped::default() {
            println!("  left out as noise or an echo, or cut: {dropped:?}");
        }
        Ok(text)
    }

    fn forget(&mut self) {
        self.runner.end();
        self.assembler = Assembler::default();
        self.said.clear();
    }
}

/// The speech models, loaded once and kept.
pub struct Models {
    speech: Speech,
    language: String,
    listener: Option<Listener>,
}

impl Models {
    /// Slow: it reads the models and runs them once, so the first dictation
    /// does not wait for what is set up on first use.
    pub fn load(files: &SpeechModels, language: &str) -> Result<Self, SpeechError> {
        let mut speech = Speech::load(files)?;
        speech.listen(SegmentRules::dictation())?;
        speech.transcribe(&[0.0; 16_000], language)?;
        Ok(Self {
            speech,
            language: language.into(),
            listener: None,
        })
    }
}

impl Runner for Models {
    fn cut(&mut self, sound: &[f32]) -> Result<Vec<Piece>, String> {
        let listener = match &mut self.listener {
            Some(listener) => listener,
            none => none.insert(
                self.speech
                    .listen(SegmentRules::dictation())
                    .map_err(|e| e.to_string())?,
            ),
        };
        let cut = listener.feed(sound).map_err(|e| e.to_string())?;
        Ok(cut.into_iter().map(Piece::from).collect())
    }

    fn end(&mut self) -> Vec<Piece> {
        let rest = self.listener.take().map(Listener::finish);
        rest.into_iter().flatten().map(Piece::from).collect()
    }

    fn words(&mut self, sound: &[f32]) -> Result<String, String> {
        let text = self
            .speech
            .transcribe(sound, &self.language)
            .map_err(|e| e.to_string())?;
        if !text.complete {
            println!("  the model stopped early; words may be missing");
        }
        Ok(text.text)
    }
}

impl From<isonomic_speech::Segment> for Piece {
    fn from(segment: isonomic_speech::Segment) -> Self {
        Self {
            start_ms: segment.start_ms(),
            end_ms: segment.end_ms(),
            sound: segment.pcm,
        }
    }
}
