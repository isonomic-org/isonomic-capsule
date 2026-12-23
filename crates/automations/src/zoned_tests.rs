// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;

fn cron(text: &str) -> Cron {
    Cron::parse(text).unwrap()
}

fn tz(name: &str) -> TimeZone {
    zone(name).unwrap_or_else(|| panic!("{name} is a known zone"))
}

fn next(expr: &str, zone_name: &str, after: i64) -> Option<i64> {
    next_after(&cron(expr), &tz(zone_name), after)
}

/// The first `count` fires strictly after `after`.
fn fires(expr: &str, zone_name: &str, after: i64, count: usize) -> Vec<i64> {
    let (c, z) = (cron(expr), tz(zone_name));
    let mut at = after;
    let mut out = Vec::new();
    for _ in 0..count {
        at = next_after(&c, &z, at).expect("a fire");
        out.push(at);
    }
    out
}

/// 2026-12-14T00:00:00Z, a Monday.
const DEC_14: i64 = 1_797_206_400;
/// 2026-12-14T09:00:00Z.
const DEC_14_9: i64 = 1_797_238_800;

#[test]
fn a_daily_time_in_utc() {
    assert_eq!(next("0 9 * * *", "UTC", DEC_14), Some(DEC_14_9));
    // The next ones: 2026-12-15T09:00:00Z and 2026-12-16T09:00:00Z.
    assert_eq!(
        fires("0 9 * * *", "UTC", DEC_14, 3),
        [DEC_14_9, 1_797_325_200, 1_797_411_600]
    );
}

#[test]
fn the_next_fire_is_strictly_after() {
    // A second before the fire gives the fire.
    assert_eq!(next("0 9 * * *", "UTC", DEC_14_9 - 1), Some(DEC_14_9));
    // At the fire, or within its minute, gives the next day's:
    // 2026-12-15T09:00:00Z.
    assert_eq!(next("0 9 * * *", "UTC", DEC_14_9), Some(1_797_325_200));
    assert_eq!(next("0 9 * * *", "UTC", DEC_14_9 + 30), Some(1_797_325_200));
    // Every minute: 2026-12-14T09:00:30Z gives 09:01:00Z.
    assert_eq!(next("* * * * *", "UTC", DEC_14_9 + 30), Some(DEC_14_9 + 60));
    assert_eq!(next("* * * * *", "UTC", DEC_14_9), Some(DEC_14_9 + 60));
}

#[test]
fn a_daily_time_in_named_zones() {
    // 09:00 in Paris in December (+01:00) is 2026-12-14T08:00:00Z.
    assert_eq!(
        next("0 9 * * *", "Europe/Paris", DEC_14),
        Some(1_797_235_200)
    );
    // 09:00 in New York in December (-05:00) is 2026-12-14T14:00:00Z.
    assert_eq!(
        next("0 9 * * *", "America/New_York", DEC_14),
        Some(1_797_256_800)
    );
    // 09:00 in Kolkata (+05:30) is 2026-12-14T03:30:00Z.
    assert_eq!(
        next("0 9 * * *", "Asia/Kolkata", DEC_14),
        Some(1_797_219_000)
    );
}

#[test]
fn the_day_of_the_week_is_the_local_one() {
    // 2026-12-14T00:00:00Z is still Sunday evening in New York; Monday
    // 23:00 there (-05:00) is 2026-12-15T04:00:00Z, a Tuesday in UTC.
    assert_eq!(
        next("0 23 * * mon", "America/New_York", DEC_14),
        Some(1_797_307_200)
    );
    // Sunday 20:00 in New York is 2026-12-14T01:00:00Z, the same evening.
    assert_eq!(
        next("0 20 * * sun", "America/New_York", DEC_14),
        Some(1_797_210_000)
    );
}

/// 2026-03-08T00:00:00Z: the day New York's clocks go from 02:00 EST
/// straight to 03:00 EDT, at 07:00:00Z.
const MAR_8: i64 = 1_772_928_000;
/// 2026-03-08T07:00:00Z: 03:00 EDT, the first minute after the gap.
const MAR_8_GAP_END: i64 = 1_772_953_200;

#[test]
fn a_local_time_that_does_not_exist_fires_at_the_first_that_does() {
    assert_eq!(
        next("30 2 * * *", "America/New_York", MAR_8),
        Some(MAR_8_GAP_END)
    );
    // The day after, 02:30 EDT is 2026-03-09T06:30:00Z.
    assert_eq!(
        next("30 2 * * *", "America/New_York", MAR_8_GAP_END),
        Some(1_773_037_800)
    );
    // Midnight to 03:00 local: 02:00 and 03:00 that night are the same
    // instant, and fire once.
    assert_eq!(
        fires("0 2,3 * * *", "America/New_York", MAR_8, 2),
        // 2026-03-08T07:00:00Z, then 2026-03-09T06:00:00Z (02:00 EDT).
        [MAR_8_GAP_END, 1_773_036_000]
    );
}

#[test]
fn every_minute_across_the_gap_fires_once_at_its_end() {
    // From 01:59 EST (2026-03-08T06:59:00Z): 03:00 EDT, then 03:01.
    let before = MAR_8_GAP_END - 60;
    assert_eq!(
        fires("* * * * *", "America/New_York", before - 60, 4),
        [
            before,
            MAR_8_GAP_END,
            MAR_8_GAP_END + 60,
            MAR_8_GAP_END + 120
        ]
    );
    // Every minute of the hour that is skipped: one fire, at 03:00 EDT,
    // then 02:00 EDT the day after (2026-03-09T06:00:00Z).
    assert_eq!(
        fires("* 2 * * *", "America/New_York", MAR_8, 2),
        [MAR_8_GAP_END, 1_773_036_000]
    );
}

/// 2026-11-01T00:00:00Z: the day New York's clocks go back from 02:00 EDT
/// to 01:00 EST, at 06:00:00Z.
const NOV_1: i64 = 1_793_491_200;

#[test]
fn a_local_time_that_happens_twice_fires_once_the_first_time() {
    // 01:30 EDT is 2026-11-01T05:30:00Z; 01:30 EST (06:30Z) gives no fire.
    assert_eq!(
        next("30 1 * * *", "America/New_York", NOV_1),
        Some(1_793_511_000)
    );
    // Then 01:30 EST the day after: 2026-11-02T06:30:00Z.
    assert_eq!(
        next("30 1 * * *", "America/New_York", 1_793_511_000),
        Some(1_793_601_000)
    );
    // From inside the second 01:00 hour (01:10 EST, 06:10Z), the next is
    // the day after.
    assert_eq!(
        next("30 1 * * *", "America/New_York", 1_793_513_400),
        Some(1_793_601_000)
    );
}

#[test]
fn hourly_across_the_fall_back_has_no_second_one_oclock() {
    // From 00:00 EDT (2026-11-01T04:00:00Z): 01:00 EDT (05:00Z), 02:00
    // EST (07:00Z), 03:00 EST (08:00Z); 06:00Z, the second 01:00, is not
    // one of them.
    assert_eq!(
        fires("0 * * * *", "America/New_York", 1_793_505_600, 3),
        [1_793_509_200, 1_793_516_400, 1_793_520_000]
    );
}

#[test]
fn a_fire_across_the_year_boundary() {
    // 2027-01-01T00:00:00Z.
    assert_eq!(next("0 0 1 1 *", "UTC", DEC_14), Some(1_798_761_600));
    assert_eq!(next("@yearly", "UTC", DEC_14), Some(1_798_761_600));
    // From 2026-12-31T23:59:00Z, every minute gives the new year.
    assert_eq!(next("* * * * *", "UTC", 1_798_761_540), Some(1_798_761_600));
    // Midnight in Tokyo (+09:00) on New Year's Day is
    // 2026-12-31T15:00:00Z.
    assert_eq!(
        next("0 0 1 jan *", "Asia/Tokyo", DEC_14),
        Some(1_798_729_200)
    );
    // The last minute of the year in UTC, from 2026-12-14:
    // 2026-12-31T23:59:00Z.
    assert_eq!(next("59 23 31 12 *", "UTC", DEC_14), Some(1_798_761_540));
}

#[test]
fn the_29th_of_february_waits_for_a_leap_year() {
    // 2028-02-29T00:00:00Z.
    assert_eq!(next("0 0 29 2 *", "UTC", DEC_14), Some(1_835_395_200));
    // And the one after: 2032-02-29T00:00:00Z.
    assert_eq!(
        next("0 0 29 2 *", "UTC", 1_835_395_200),
        Some(1_961_625_600)
    );
}

#[test]
fn the_30th_of_february_never_fires() {
    assert_eq!(next("0 0 30 2 *", "UTC", DEC_14), None);
    assert_eq!(next("0 0 31 4,6,9,11 *", "Europe/Paris", DEC_14), None);
}

#[test]
fn only_known_zones_are_found() {
    assert!(zone("UTC").is_some());
    assert!(zone("Europe/Paris").is_some());
    assert!(zone("America/New_York").is_some());
    assert!(zone("Mars/Olympus_Mons").is_none());
    assert!(zone("").is_none());
    assert!(zone(&"A".repeat(65)).is_none());
}

#[test]
fn local_text_is_the_local_time_with_its_offset() {
    assert_eq!(
        local_text(&TimeZone::UTC, DEC_14_9),
        "2026-12-14T09:00:00+00:00"
    );
    assert_eq!(
        local_text(&tz("America/New_York"), DEC_14_9),
        "2026-12-14T04:00:00-05:00"
    );
    assert_eq!(
        local_text(&tz("Europe/Paris"), DEC_14_9 + 5),
        "2026-12-14T10:00:05+01:00"
    );
    assert_eq!(
        local_text(&tz("Asia/Kolkata"), DEC_14_9),
        "2026-12-14T14:30:00+05:30"
    );
    // Summer time: 2026-03-08T07:00:00Z is 03:00 EDT.
    assert_eq!(
        local_text(&tz("America/New_York"), MAR_8_GAP_END),
        "2026-03-08T03:00:00-04:00"
    );
    // Past the dates handled, the bare number.
    assert_eq!(local_text(&TimeZone::UTC, i64::MAX), i64::MAX.to_string());
}
