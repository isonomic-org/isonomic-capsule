// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Five-field cron rules (`minute hour day-of-month month day-of-week`),
//! evaluated in local time at a fixed offset from UTC.
//!
//! Each field takes `*`, a number, a range `a-b`, a step `*/n`, `a-b/n` or
//! `a/n`, and lists of those joined by commas. Months and weekdays also
//! take three-letter English names; weekday 7 is Sunday, as 0 is. When both
//! day fields are restricted, a day matching either one runs (the usual
//! cron rule). `@hourly`, `@daily` (`@midnight`), `@weekly`, `@monthly` and
//! `@yearly` (`@annually`) stand for their five fields.

use super::time::{civil, MINUTE_MS};
use harness_core::Millis;

/// How far ahead [`Cron::next_after`] looks: past any leap day.
const HORIZON_DAYS: i64 = 366 * 8 + 2;

/// A parsed rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u32,
    days: u32,
    months: u16,
    weekdays: u8,
    any_day: bool,
    any_weekday: bool,
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

struct Field {
    name: &'static str,
    low: u32,
    high: u32,
    names: &'static [&'static str],
    /// Where the first name counts from.
    names_from: u32,
}

const FIELDS: [Field; 5] = [
    Field {
        name: "minute",
        low: 0,
        high: 59,
        names: &[],
        names_from: 0,
    },
    Field {
        name: "hour",
        low: 0,
        high: 23,
        names: &[],
        names_from: 0,
    },
    Field {
        name: "day of the month",
        low: 1,
        high: 31,
        names: &[],
        names_from: 0,
    },
    Field {
        name: "month",
        low: 1,
        high: 12,
        names: &MONTHS,
        names_from: 1,
    },
    // 7 is read as Sunday once parsed.
    Field {
        name: "day of the week",
        low: 0,
        high: 7,
        names: &WEEKDAYS,
        names_from: 0,
    },
];

impl Field {
    fn value(&self, text: &str) -> Result<u32, String> {
        let lower = text.to_ascii_lowercase();
        if let Some(i) = self.names.iter().position(|n| *n == lower) {
            return Ok(i as u32 + self.names_from);
        }
        let n: u32 = text
            .parse()
            .map_err(|_| format!("\"{text}\" is not a valid {}", self.name))?;
        if n < self.low || n > self.high {
            return Err(format!(
                "the {} must be from {} to {}, not {n}",
                self.name, self.low, self.high
            ));
        }
        Ok(n)
    }

    /// The field's values as bits, and whether it was `*`.
    fn parse(&self, text: &str) -> Result<(u64, bool), String> {
        let mut bits = 0u64;
        let any = text == "*";
        for item in text.split(',') {
            let (range, step) = match item.split_once('/') {
                Some((range, step)) => {
                    let step: u32 = step
                        .parse()
                        .ok()
                        .filter(|s| *s > 0)
                        .ok_or_else(|| format!("\"{step}\" is not a valid step"))?;
                    (range, step)
                }
                None => (item, 1),
            };
            let (from, to) = match range {
                "*" => (self.low, self.high),
                _ => match range.split_once('-') {
                    Some((a, b)) => (self.value(a)?, self.value(b)?),
                    // `a/n` runs from a to the end.
                    None if item.contains('/') => (self.value(range)?, self.high),
                    None => {
                        let a = self.value(range)?;
                        (a, a)
                    }
                },
            };
            if from > to {
                return Err(format!("the {} range {range} runs backwards", self.name));
            }
            for v in (from..=to).step_by(step as usize) {
                bits |= 1 << v;
            }
        }
        Ok((bits, any))
    }
}

impl Cron {
    /// Parse a rule; the error is a sentence a person or a model can act on.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let expanded = match text.to_ascii_lowercase().as_str() {
            "@yearly" | "@annually" => "0 0 1 1 *",
            "@monthly" => "0 0 1 * *",
            "@weekly" => "0 0 * * 0",
            "@daily" | "@midnight" => "0 0 * * *",
            "@hourly" => "0 * * * *",
            _ if text.starts_with('@') => return Err(format!("\"{text}\" is not a known rule")),
            _ => text,
        };
        let parts: Vec<&str> = expanded.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(format!(
                "a cron rule has five fields (minute hour day month weekday); \"{text}\" has {}",
                parts.len()
            ));
        }
        let mut fields = [(0u64, false); 5];
        for (i, (field, part)) in FIELDS.iter().zip(&parts).enumerate() {
            fields[i] = field.parse(part)?;
        }
        let (weekdays, any_weekday) = fields[4];
        // Sunday is 0 and 7.
        let weekdays = ((weekdays | (weekdays >> 7)) & 0x7f) as u8;
        let cron = Self {
            minutes: fields[0].0,
            hours: fields[1].0 as u32,
            days: fields[2].0 as u32,
            months: fields[3].0 as u16,
            weekdays,
            any_day: fields[2].1,
            any_weekday,
        };
        if cron.next_after(0, 0).is_none() {
            return Err(format!("\"{text}\" names a day that never comes"));
        }
        Ok(cron)
    }

    fn day_matches(&self, day: u32, weekday: u32) -> bool {
        let dom = self.days & (1 << day) != 0;
        let dow = self.weekdays & (1 << weekday) != 0;
        match (self.any_day, self.any_weekday) {
            (true, true) => true,
            (true, false) => dow,
            (false, true) => dom,
            (false, false) => dom || dow,
        }
    }

    /// The first minute in this day at or after `from` (minutes since
    /// midnight) that the rule names.
    fn first_minute(&self, from: u32) -> Option<u32> {
        (from / 60..24)
            .filter(|h| self.hours & (1 << h) != 0)
            .flat_map(|h| (0..60).map(move |m| h * 60 + m))
            .find(|t| *t >= from && self.minutes & (1 << (t % 60)) != 0)
    }

    /// The first time strictly after `after` that the rule names, read at
    /// `offset_minutes` from UTC; `None` if none comes within eight years.
    pub fn next_after(&self, after: Millis, offset_minutes: i32) -> Option<Millis> {
        let offset = i64::from(offset_minutes);
        // The next whole local minute after `after`.
        let local = (after as i64).div_euclid(MINUTE_MS) + offset + 1;
        let first_day = local.div_euclid(1440);
        for day in first_day..first_day + HORIZON_DAYS {
            let (_, month, dom) = civil(day);
            // 1970-01-01 was a Thursday.
            let weekday = (day + 4).rem_euclid(7) as u32;
            if self.months & (1 << month) == 0 || !self.day_matches(dom, weekday) {
                continue;
            }
            let from = if day == first_day {
                local.rem_euclid(1440) as u32
            } else {
                0
            };
            if let Some(t) = self.first_minute(from) {
                let utc = (day * 1440 + i64::from(t) - offset) * MINUTE_MS;
                return u64::try_from(utc).ok();
            }
        }
        None
    }
}

#[cfg(test)]
#[path = "cron_tests.rs"]
mod tests;
