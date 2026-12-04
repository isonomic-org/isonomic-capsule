// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The agent's side of schedules: `schedule_prompt`, `scheduled_runs` and
//! `cancel_schedule`, engine tools offered to sessions whose preset allows
//! them.
//!
//! A schedule an agent makes belongs to its session's app and runs on its
//! session's preset and model. Making one acts for the person later,
//! unattended, so `schedule_prompt` declares that it acts outward: under a
//! supervised policy the person approves it first. Listing and cancelling
//! only touch the app's own schedules.

use std::sync::Arc;

use harness_core::future::{ready, BoxFuture};
use harness_core::{Concurrency, Effect, Number, ToolKind, ToolSpec, Value};
use harness_log::SessionStore;
use harness_tools::{Tool, ToolCtx, ToolDone, ToolOutput};

use super::time::{describe, parse_local};
use super::{NewSchedule, Schedule, ScheduleError, Schedules, State, When};

/// The three tools, over `book`; `sessions` is the log they read a
/// session's preset and model from.
pub fn tools(book: Arc<Schedules>, sessions: Arc<dyn SessionStore>) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(SchedulePrompt {
            book: Arc::clone(&book),
            sessions,
        }),
        Arc::new(ScheduledRuns {
            book: Arc::clone(&book),
        }),
        Arc::new(CancelSchedule { book }),
    ]
}

fn spec(
    name: &str,
    description: &str,
    props: &[(&str, &str, &str)],
    required: &[&str],
) -> ToolSpec {
    let properties = props.iter().map(|(name, kind, about)| {
        let field = Value::object([
            ("type", Value::from(*kind)),
            ("description", Value::from(*about)),
        ]);
        (*name, field)
    });
    ToolSpec {
        name: name.into(),
        description: description.into(),
        input_schema: Value::object([
            ("type", Value::from("object")),
            ("properties", Value::object(properties)),
            ("required", Value::from(required.to_vec())),
        ]),
        kind: ToolKind::Engine,
        effects: Vec::new(),
        concurrency: Concurrency::Serial,
    }
}

fn text<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn whole(input: &Value, key: &str) -> Option<Result<u64, String>> {
    let bad = || format!("`{key}` must be a whole number of minutes, 1 or more");
    match input.get(key)? {
        Value::Null => None,
        Value::Number(Number::Unsigned(n)) if *n > 0 => Some(Ok(*n)),
        Value::Number(Number::Float(f)) if *f >= 1.0 && f.fract() == 0.0 => Some(Ok(*f as u64)),
        _ => Some(Err(bad())),
    }
}

fn done(result: Result<String, String>) -> BoxFuture<'static, ToolOutput> {
    ready(ToolOutput::Done(match result {
        Ok(text) => ToolDone::ok(text),
        Err(why) => ToolDone::error("invalid_input", &why),
    }))
}

fn refused(e: ScheduleError) -> String {
    match e {
        ScheduleError::NotFound => "No such schedule; `scheduled_runs` lists them.".into(),
        other => format!("{}.", capitalise(&other.to_string())),
    }
}

fn capitalise(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// One line about a schedule.
fn line(s: &Schedule, book: &Schedules) -> String {
    let rule = match &s.when {
        When::At(_) => "once".to_string(),
        When::Cron(rule) => format!("on `{rule}`"),
    };
    let next = match (s.state, s.next_at) {
        (State::Active, Some(at)) => format!("next {}", describe(at, book.zone())),
        (State::Done, _) => "done".into(),
        _ => "cancelled".into(),
    };
    format!("{} · \"{}\" · {rule} · {next}", s.id, s.title)
}

struct SchedulePrompt {
    book: Arc<Schedules>,
    sessions: Arc<dyn SessionStore>,
}

impl SchedulePrompt {
    fn when(&self, input: &Value, now: u64) -> Result<When, String> {
        let offset = self.book.zone().offset_minutes(now);
        let at = text(input, "at").map(|t| parse_local(t, offset));
        let after = whole(input, "in_minutes").map(|m| m.map(|m| now + m * 60_000));
        let cron = text(input, "cron").map(|c| c.to_string());
        match (at, after, cron) {
            (Some(at), None, None) => at.map(When::At),
            (None, Some(after), None) => after.map(When::At),
            (None, None, Some(rule)) => Ok(When::Cron(rule)),
            (None, None, None) => Err("Say when: give `at`, `in_minutes` or `cron`.".into()),
            _ => Err("Give only one of `at`, `in_minutes` and `cron`.".into()),
        }
    }

    async fn schedule(&self, input: &Value, cx: &ToolCtx) -> Result<String, String> {
        let prompt = text(input, "prompt").ok_or("`prompt` is needed: what to ask then.")?;
        let when = self.when(input, self.book.now())?;
        let metas = self
            .sessions
            .list_meta(Some(&cx.app))
            .await
            .map_err(|e| format!("This conversation could not be read: {e:?}"))?;
        let meta = metas
            .into_iter()
            .find(|m| m.id == cx.session)
            .ok_or("This conversation could not be found.")?;
        let new = NewSchedule {
            preset: meta.preset.id,
            model: meta.model,
            title: text(input, "title").map(str::to_string),
            prompt: prompt.to_string(),
            when,
            created_by: Some(cx.session.clone()),
        };
        let s = self.book.create(&cx.app, new).map_err(refused)?;
        let next = s.next_at.map(|at| describe(at, self.book.zone()));
        Ok(format!(
            "Scheduled {} (\"{}\"). Next run: {}. Each run starts a new conversation.",
            s.id,
            s.title,
            next.unwrap_or_default()
        ))
    }
}

impl Tool for SchedulePrompt {
    fn spec(&self) -> ToolSpec {
        let mut s = spec(
            "schedule_prompt",
            "Schedule a prompt to run later, once or on a repeating rule. Each run starts \
             a new conversation with the same assistant and the prompt as its first \
             message. Give exactly one of `at`, `in_minutes` or `cron`.",
            &[
                ("prompt", "string", "What to ask when it runs."),
                ("title", "string", "A short name for the schedule."),
                (
                    "at",
                    "string",
                    "Once, at this local date and time: YYYY-MM-DD HH:MM.",
                ),
                ("in_minutes", "integer", "Once, this many minutes from now."),
                (
                    "cron",
                    "string",
                    "Repeating, on a five-field cron rule in local time \
                     (minute hour day month weekday), such as `0 9 * * mon-fri`.",
                ),
            ],
            &["prompt"],
        );
        s.effects = vec![Effect::ActsOutward];
        s
    }

    fn call<'a>(&'a self, input: &'a Value, cx: &'a ToolCtx) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let result = self.schedule(input, cx).await;
            done(result).await
        })
    }
}

struct ScheduledRuns {
    book: Arc<Schedules>,
}

impl Tool for ScheduledRuns {
    fn spec(&self) -> ToolSpec {
        let mut s = spec(
            "scheduled_runs",
            "List this app's active schedules, with when each runs next.",
            &[],
            &[],
        );
        s.concurrency = Concurrency::Parallel;
        s
    }

    fn call<'a>(&'a self, _input: &'a Value, cx: &'a ToolCtx) -> BoxFuture<'a, ToolOutput> {
        let listed = self.book.list(Some(&cx.app)).map_err(refused).map(|all| {
            let lines: Vec<String> = all
                .iter()
                .filter(|s| s.state == State::Active)
                .map(|s| line(s, &self.book))
                .collect();
            match lines.is_empty() {
                true => "No active schedules.".to_string(),
                false => lines.join("\n"),
            }
        });
        done(listed)
    }
}

struct CancelSchedule {
    book: Arc<Schedules>,
}

impl Tool for CancelSchedule {
    fn spec(&self) -> ToolSpec {
        spec(
            "cancel_schedule",
            "Cancel one of this app's schedules, so it never runs again.",
            &[("schedule", "string", "The schedule's id, such as sch-3.")],
            &["schedule"],
        )
    }

    fn call<'a>(&'a self, input: &'a Value, cx: &'a ToolCtx) -> BoxFuture<'a, ToolOutput> {
        let result = text(input, "schedule")
            .ok_or_else(|| "`schedule` is needed: the id `scheduled_runs` shows.".to_string())
            .and_then(|id| self.book.cancel(Some(&cx.app), id).map_err(refused))
            .map(|s| match s.state {
                State::Done => format!(
                    "{} (\"{}\") already ran; it will not run again.",
                    s.id, s.title
                ),
                _ => format!(
                    "Cancelled {} (\"{}\"). It will not run again.",
                    s.id, s.title
                ),
            });
        done(result)
    }
}

#[cfg(test)]
#[path = "tool_tests.rs"]
mod tests;
