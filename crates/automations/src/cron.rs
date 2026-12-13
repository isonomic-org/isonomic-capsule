// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Five-field cron expressions: minute, hour, day of the month, month and
//! day of the week, as in the classic cron table.
//!
//! Each field takes `*`, a number or name, a range `a-b`, a step `*/n`,
//! `a-b/n` or `a/n`, and lists of these joined by commas. Months take
//! `jan` to `dec`, days of the week `sun` to `sat`, and both 0 and 7 are
//! Sunday. `@hourly`, `@daily` (or `@midnight`), `@weekly`, `@monthly` and
//! `@yearly` (or `@annually`) stand for their usual expressions.
//!
//! When both the day of the month and the day of the week are restricted,
//! a day matches if either does, as in the classic cron; when either field
//! starts with `*` (`*` or `*/n`), a day must match both.

use std::fmt;

/// A parsed expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u64,
    /// Bits 1 to 31.
    days: u64,
    /// Bits 1 to 12.
    months: u64,
    /// Bits 0 (Sunday) to 6.
    weekdays: u64,
    /// The day of the month field was not `*`.
    days_restricted: bool,
    /// The day of the week field was not `*`.
    weekdays_restricted: bool,
}

/// Why an expression was refused, for the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CronError(pub String);

impl fmt::Display for CronError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CronError {}

/// The longest expression taken, in bytes.
pub const MAX_CRON: usize = 200;

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

struct Field {
    what: &'static str,
    min: u32,
    max: u32,
    names: &'static [&'static str],
    /// The first name stands for this number.
    first_name: u32,
}

const MINUTE: Field = Field {
    what: "minute",
    min: 0,
    max: 59,
    names: &[],
    first_name: 0,
};
const HOUR: Field = Field {
    what: "hour",
    min: 0,
    max: 23,
    names: &[],
    first_name: 0,
};
const DAY: Field = Field {
    what: "day of the month",
    min: 1,
    max: 31,
    names: &[],
    first_name: 0,
};
const MONTH: Field = Field {
    what: "month",
    min: 1,
    max: 12,
    names: &MONTHS,
    first_name: 1,
};
/// 7 is taken as Sunday too, folded onto 0 after parsing.
const WEEKDAY: Field = Field {
    what: "day of the week",
    min: 0,
    max: 7,
    names: &WEEKDAYS,
    first_name: 0,
};

fn bad(message: impl Into<String>) -> CronError {
    CronError(message.into())
}

impl Field {
    fn value(&self, text: &str) -> Result<u32, CronError> {
        let lower = text.to_ascii_lowercase();
        if let Some(i) = self.names.iter().position(|n| *n == lower) {
            return Ok(self.first_name + i as u32);
        }
        let n: u32 = text
            .parse()
            .map_err(|_| bad(format!("the {} \"{text}\" is not a number", self.what)))?;
        if n < self.min || n > self.max {
            return Err(bad(format!(
                "the {} {n} is outside {} to {}",
                self.what, self.min, self.max
            )));
        }
        Ok(n)
    }

    /// The bits one comma-separated part sets.
    fn part(&self, part: &str) -> Result<u64, CronError> {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => {
                let step: u32 = step.parse().map_err(|_| {
                    bad(format!("the {} step \"{step}\" is not a number", self.what))
                })?;
                if step == 0 || step > self.max {
                    return Err(bad(format!(
                        "the {} step {step} is out of range",
                        self.what
                    )));
                }
                (range, Some(step))
            }
            None => (part, None),
        };
        let (from, to) = if range == "*" {
            (self.min, self.max)
        } else if let Some((a, b)) = range.split_once('-') {
            let (a, b) = (self.value(a)?, self.value(b)?);
            if a > b {
                return Err(bad(format!(
                    "the {} range {range} runs backwards",
                    self.what
                )));
            }
            (a, b)
        } else {
            let a = self.value(range)?;
            // `a/n` runs from `a` to the end; a bare `a` is just `a`.
            (a, if step.is_some() { self.max } else { a })
        };
        let step = step.unwrap_or(1);
        let mut bits = 0u64;
        let mut n = from;
        while n <= to {
            bits |= 1 << n;
            n += step;
        }
        Ok(bits)
    }

    fn parse(&self, text: &str) -> Result<u64, CronError> {
        let mut bits = 0;
        for part in text.split(',') {
            if part.is_empty() {
                return Err(bad(format!("the {} field has an empty part", self.what)));
            }
            bits |= self.part(part)?;
        }
        Ok(bits)
    }
}

fn alias(text: &str) -> Option<&'static str> {
    Some(match text.to_ascii_lowercase().as_str() {
        "@hourly" => "0 * * * *",
        "@daily" | "@midnight" => "0 0 * * *",
        "@weekly" => "0 0 * * 0",
        "@monthly" => "0 0 1 * *",
        "@yearly" | "@annually" => "0 0 1 1 *",
        _ => return None,
    })
}

impl Cron {
    /// Parse `text`. Whitespace around and between the fields is free.
    pub fn parse(text: &str) -> Result<Self, CronError> {
        if text.len() > MAX_CRON {
            return Err(bad(format!(
                "the schedule is longer than {MAX_CRON} characters"
            )));
        }
        let text = text.trim();
        let text = alias(text).unwrap_or(text);
        if text.starts_with('@') {
            return Err(bad(format!("\"{text}\" is not a schedule name")));
        }
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields[..] else {
            return Err(bad(format!(
                "a schedule has five fields (minute, hour, day, month, day of the week); \
                 this one has {}",
                fields.len()
            )));
        };
        let mut weekdays = WEEKDAY.parse(weekday)?;
        if weekdays & (1 << 7) != 0 {
            weekdays = (weekdays & !(1 << 7)) | 1;
        }
        Ok(Self {
            minutes: MINUTE.parse(minute)?,
            hours: HOUR.parse(hour)?,
            days: DAY.parse(day)?,
            months: MONTH.parse(month)?,
            weekdays,
            days_restricted: !day.starts_with('*'),
            weekdays_restricted: !weekday.starts_with('*'),
        })
    }

    pub fn minute(&self, minute: u32) -> bool {
        self.minutes & (1 << minute) != 0
    }

    pub fn hour(&self, hour: u32) -> bool {
        self.hours & (1 << hour) != 0
    }

    pub fn month(&self, month: u32) -> bool {
        self.months & (1 << month) != 0
    }

    /// Whether a day matches: `day` of the month (1 to 31), `weekday` 0
    /// (Sunday) to 6.
    pub fn day(&self, day: u32, weekday: u32) -> bool {
        let by_day = self.days & (1 << day) != 0;
        let by_weekday = self.weekdays & (1 << weekday) != 0;
        // As the classic cron: either, when both fields are restricted;
        // otherwise both, so a `*/2` still steps its field.
        match self.days_restricted && self.weekdays_restricted {
            true => by_day || by_weekday,
            false => by_day && by_weekday,
        }
    }
}

#[cfg(test)]
#[path = "cron_tests.rs"]
mod tests;
