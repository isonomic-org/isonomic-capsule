// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;
use crate::schedule::time::parse_local;

fn at(text: &str) -> Millis {
    parse_local(text, 0).unwrap()
}

fn next(rule: &str, after: &str) -> Millis {
    Cron::parse(rule).unwrap().next_after(at(after), 0).unwrap()
}

#[test]
fn every_field_form_reads() {
    // 2026-12-04 is a Friday.
    assert_eq!(
        next("* * * * *", "2026-12-04 10:00"),
        at("2026-12-04 10:01")
    );
    assert_eq!(
        next("0 9 * * *", "2026-12-04 08:59:59"),
        at("2026-12-04 09:00")
    );
    assert_eq!(
        next("0 9 * * *", "2026-12-04 09:00"),
        at("2026-12-05 09:00")
    );
    assert_eq!(
        next("*/15 * * * *", "2026-12-04 10:01"),
        at("2026-12-04 10:15")
    );
    assert_eq!(
        next("5/20 * * * *", "2026-12-04 10:26"),
        at("2026-12-04 10:45")
    );
    assert_eq!(
        next("0 9-17/4 * * *", "2026-12-04 13:30"),
        at("2026-12-04 17:00")
    );
    assert_eq!(
        next("30 8 * * mon-fri", "2026-12-04 09:00"),
        at("2026-12-07 08:30")
    );
    assert_eq!(
        next("0 0 1 jan *", "2026-12-04 00:00"),
        at("2027-01-01 00:00")
    );
    assert_eq!(
        next("0 12 * * 7", "2026-12-04 00:00"),
        at("2026-12-06 12:00")
    );
    assert_eq!(
        next("0 12 * * 0", "2026-12-04 00:00"),
        at("2026-12-06 12:00")
    );
    assert_eq!(
        next("0 0,12 * * *", "2026-12-04 00:00"),
        at("2026-12-04 12:00")
    );
}

#[test]
fn shortcuts_stand_for_their_fields() {
    assert_eq!(next("@hourly", "2026-12-04 10:20"), at("2026-12-04 11:00"));
    assert_eq!(next("@daily", "2026-12-04 10:20"), at("2026-12-05 00:00"));
    assert_eq!(next("@weekly", "2026-12-04 10:20"), at("2026-12-06 00:00"));
    assert_eq!(next("@monthly", "2026-12-04 10:20"), at("2027-01-01 00:00"));
    assert_eq!(next("@yearly", "2026-12-04 10:20"), at("2027-01-01 00:00"));
}

#[test]
fn both_day_fields_restricted_means_either() {
    // The 15th, or any Monday: Monday the 7th comes first.
    assert_eq!(
        next("0 9 15 * mon", "2026-12-04 10:00"),
        at("2026-12-07 09:00")
    );
    assert_eq!(
        next("0 9 5 * mon", "2026-12-04 10:00"),
        at("2026-12-05 09:00")
    );
}

#[test]
fn a_leap_day_is_found_years_ahead() {
    assert_eq!(
        next("0 0 29 2 *", "2026-12-04 00:00"),
        at("2028-02-29 00:00")
    );
    assert_eq!(
        next("0 0 31 * *", "2027-04-01 00:00"),
        at("2027-05-31 00:00")
    );
}

#[test]
fn the_rule_is_read_in_local_time() {
    let rule = Cron::parse("0 9 * * *").unwrap();
    // 09:00 in New York (UTC-5) is 14:00 UTC.
    let after = parse_local("2026-12-04 10:00", -300).unwrap();
    assert_eq!(rule.next_after(after, -300), Some(at("2026-12-05 14:00")));
    let before = parse_local("2026-12-04 08:00", -300).unwrap();
    assert_eq!(rule.next_after(before, -300), Some(at("2026-12-04 14:00")));
    // East of UTC, the local day starts the evening before.
    let lisbon_summer = parse_local("2026-07-01 08:00", 60).unwrap();
    assert_eq!(
        rule.next_after(lisbon_summer, 60),
        Some(at("2026-07-01 08:00"))
    );
}

#[test]
fn a_bad_rule_says_what_is_wrong() {
    let cases = [
        ("0 9 * *", "five fields"),
        ("60 * * * *", "minute must be from 0 to 59"),
        ("* 24 * * *", "hour must be from 0 to 23"),
        ("* * 0 * *", "day of the month must be from 1 to 31"),
        ("* * * 13 *", "month must be from 1 to 12"),
        ("* * * * 8", "day of the week must be from 0 to 7"),
        ("*/0 * * * *", "not a valid step"),
        ("10-5 * * * *", "runs backwards"),
        ("x * * * *", "not a valid minute"),
        ("@sometimes", "not a known rule"),
        ("0 0 30 2 *", "never comes"),
    ];
    for (rule, says) in cases {
        let error = Cron::parse(rule).unwrap_err();
        assert!(error.contains(says), "{rule}: {error}");
    }
}
