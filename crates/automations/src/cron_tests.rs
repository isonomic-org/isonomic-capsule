// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;

fn cron(text: &str) -> Cron {
    Cron::parse(text).unwrap_or_else(|e| panic!("{text:?} was refused: {e}"))
}

fn refused(text: &str) -> String {
    match Cron::parse(text) {
        Ok(c) => panic!("{text:?} was taken: {c:?}"),
        Err(e) => e.0,
    }
}

fn minutes(c: &Cron) -> Vec<u32> {
    (0..60).filter(|m| c.minute(*m)).collect()
}

fn hours(c: &Cron) -> Vec<u32> {
    (0..24).filter(|h| c.hour(*h)).collect()
}

fn months(c: &Cron) -> Vec<u32> {
    (1..=12).filter(|m| c.month(*m)).collect()
}

/// The days of the month set, read from the field itself.
fn days(c: &Cron) -> Vec<u32> {
    (1..=31).filter(|d| c.days & (1 << d) != 0).collect()
}

/// The days of the week set, read from the field itself (0 is Sunday).
fn weekdays(c: &Cron) -> Vec<u32> {
    (0..=7).filter(|w| c.weekdays & (1 << w) != 0).collect()
}

#[test]
fn a_star_takes_every_value() {
    let c = cron("* * * * *");
    assert_eq!(minutes(&c), (0..60).collect::<Vec<_>>());
    assert_eq!(hours(&c), (0..24).collect::<Vec<_>>());
    assert_eq!(days(&c), (1..=31).collect::<Vec<_>>());
    assert_eq!(months(&c), (1..=12).collect::<Vec<_>>());
    assert_eq!(weekdays(&c), (0..7).collect::<Vec<_>>());
    assert!(!c.days_restricted && !c.weekdays_restricted);
    for (day, weekday) in [(1, 0), (15, 3), (31, 6)] {
        assert!(c.day(day, weekday));
    }
}

#[test]
fn numbers_take_one_value_each() {
    let c = cron("5 4 3 2 1");
    assert_eq!(minutes(&c), [5]);
    assert_eq!(hours(&c), [4]);
    assert_eq!(days(&c), [3]);
    assert_eq!(months(&c), [2]);
    assert_eq!(weekdays(&c), [1]);
    assert!(c.days_restricted && c.weekdays_restricted);
}

#[test]
fn the_ends_of_each_field_are_taken() {
    let c = cron("0,59 0,23 1,31 1,12 0,6");
    assert_eq!(minutes(&c), [0, 59]);
    assert_eq!(hours(&c), [0, 23]);
    assert_eq!(days(&c), [1, 31]);
    assert_eq!(months(&c), [1, 12]);
    assert_eq!(weekdays(&c), [0, 6]);
}

#[test]
fn ranges_take_both_ends() {
    let c = cron("10-12 8-17 1-3 6-8 1-5");
    assert_eq!(minutes(&c), [10, 11, 12]);
    assert_eq!(hours(&c), (8..=17).collect::<Vec<_>>());
    assert_eq!(days(&c), [1, 2, 3]);
    assert_eq!(months(&c), [6, 7, 8]);
    assert_eq!(weekdays(&c), [1, 2, 3, 4, 5]);
    // A range of one value.
    assert_eq!(minutes(&cron("7-7 * * * *")), [7]);
}

#[test]
fn steps_over_the_whole_field_a_range_or_from_a_start() {
    assert_eq!(minutes(&cron("*/15 * * * *")), [0, 15, 30, 45]);
    assert_eq!(minutes(&cron("10-30/5 * * * *")), [10, 15, 20, 25, 30]);
    assert_eq!(minutes(&cron("5/20 * * * *")), [5, 25, 45]);
    assert_eq!(hours(&cron("0 */7 * * *")), [0, 7, 14, 21]);
    assert_eq!(days(&cron("0 0 */10 * *")), [1, 11, 21, 31]);
    assert_eq!(months(&cron("0 0 1 */3 *")), [1, 4, 7, 10]);
    // A step past the end of its range sets just the start.
    assert_eq!(minutes(&cron("10-20/30 * * * *")), [10]);
    // The largest step a field takes.
    assert_eq!(minutes(&cron("*/59 * * * *")), [0, 59]);
}

#[test]
fn lists_join_their_parts() {
    let c = cron("1,2,5-7,*/30 3,4 1,15 jan,jul mon,wed,fri");
    assert_eq!(minutes(&c), [0, 1, 2, 5, 6, 7, 30]);
    assert_eq!(hours(&c), [3, 4]);
    assert_eq!(days(&c), [1, 15]);
    assert_eq!(months(&c), [1, 7]);
    assert_eq!(weekdays(&c), [1, 3, 5]);
    // A value named twice is the same value.
    assert_eq!(minutes(&cron("5,5,1-5 * * * *")), [1, 2, 3, 4, 5]);
}

#[test]
fn month_names_in_any_case() {
    for (name, n) in MONTHS.iter().zip(1..) {
        assert_eq!(months(&cron(&format!("0 0 1 {name} *"))), [n], "{name}");
        let upper = name.to_ascii_uppercase();
        assert_eq!(months(&cron(&format!("0 0 1 {upper} *"))), [n], "{upper}");
    }
    assert_eq!(months(&cron("0 0 1 Mar-May *")), [3, 4, 5]);
    assert_eq!(months(&cron("0 0 1 jAn,DEC *")), [1, 12]);
    assert_eq!(months(&cron("0 0 1 feb/4 *")), [2, 6, 10]);
    // Names mix with numbers.
    assert_eq!(months(&cron("0 0 1 2-apr *")), [2, 3, 4]);
}

#[test]
fn weekday_names_in_any_case() {
    for (name, n) in WEEKDAYS.iter().zip(0..) {
        assert_eq!(weekdays(&cron(&format!("0 0 * * {name}"))), [n], "{name}");
        let upper = name.to_ascii_uppercase();
        assert_eq!(weekdays(&cron(&format!("0 0 * * {upper}"))), [n], "{upper}");
    }
    assert_eq!(weekdays(&cron("0 0 * * MON-fri")), [1, 2, 3, 4, 5]);
    assert_eq!(weekdays(&cron("0 0 * * Sun,Sat")), [0, 6]);
}

#[test]
fn names_are_only_taken_where_they_belong() {
    assert!(refused("mon * * * *").contains("minute"));
    assert!(refused("0 jan * * *").contains("hour"));
    assert!(refused("0 0 * mon *").contains("month"));
    assert!(refused("0 0 * * jan").contains("day of the week"));
    assert!(refused("0 0 * * monday").contains("day of the week"));
}

#[test]
fn seven_is_sunday_too() {
    let c = cron("0 0 * * 7");
    assert_eq!(weekdays(&c), [0]);
    assert!(c.day(10, 0));
    assert!(!c.day(10, 6));
    assert_eq!(weekdays(&cron("0 0 * * 5-7")), [0, 5, 6]);
    assert_eq!(weekdays(&cron("0 0 * * 0,7")), [0]);
    assert_eq!(weekdays(&cron("0 0 * * 0-7")), (0..7).collect::<Vec<_>>());
    assert_eq!(cron("0 0 * * 7"), cron("0 0 * * 0"));
    assert_eq!(cron("0 0 * * 7"), cron("0 0 * * sun"));
}

#[test]
fn aliases_stand_for_their_expressions() {
    for (alias, expr) in [
        ("@hourly", "0 * * * *"),
        ("@daily", "0 0 * * *"),
        ("@midnight", "0 0 * * *"),
        ("@weekly", "0 0 * * 0"),
        ("@monthly", "0 0 1 * *"),
        ("@yearly", "0 0 1 1 *"),
        ("@annually", "0 0 1 1 *"),
    ] {
        assert_eq!(cron(alias), cron(expr), "{alias}");
        assert_eq!(cron(&alias.to_ascii_uppercase()), cron(expr), "{alias}");
    }
    assert_eq!(cron("  @Daily\t"), cron("0 0 * * *"));
}

#[test]
fn whitespace_around_and_between_fields_is_free() {
    assert_eq!(cron("  0   9\t* *  1-5 \n"), cron("0 9 * * 1-5"));
}

#[test]
fn the_wrong_number_of_fields_is_refused() {
    for text in ["", "   ", "*", "* * * *", "* * * * * *", "0 0 1 1 * 2026"] {
        let why = refused(text);
        assert!(why.contains("five fields"), "{text:?}: {why}");
    }
    assert!(refused("* * * *").contains("this one has 4"));
    assert!(refused("* * * * * *").contains("this one has 6"));
}

#[test]
fn values_out_of_range_are_refused() {
    for (text, what) in [
        ("60 * * * *", "minute"),
        ("* 24 * * *", "hour"),
        ("* * 0 * *", "day of the month"),
        ("* * 32 * *", "day of the month"),
        ("* * * 0 *", "month"),
        ("* * * 13 *", "month"),
        ("* * * * 8", "day of the week"),
        ("0-60 * * * *", "minute"),
        ("* 20-24 * * *", "hour"),
    ] {
        let why = refused(text);
        assert!(
            why.contains(what) && why.contains("outside"),
            "{text:?}: {why}"
        );
    }
}

#[test]
fn what_is_not_a_number_is_refused() {
    for text in [
        "x * * * *",
        "1.5 * * * *",
        "-1 * * * *",
        "* * * * 1-",
        "0 0 * * -5",
    ] {
        let why = refused(text);
        assert!(why.contains("not a number"), "{text:?}: {why}");
    }
}

#[test]
fn a_backwards_range_is_refused() {
    let why = refused("30-10 * * * *");
    assert!(why.contains("backwards"), "{why}");
    assert!(refused("0 0 * dec-jan *").contains("backwards"));
    assert!(refused("0 0 * * fri-mon").contains("backwards"));
}

#[test]
fn a_zero_or_oversized_step_is_refused() {
    for text in [
        "*/0 * * * *",
        "10-20/0 * * * *",
        "5/0 * * * *",
        "0 */0 * * *",
    ] {
        let why = refused(text);
        assert!(why.contains("step 0"), "{text:?}: {why}");
    }
    assert!(refused("*/60 * * * *").contains("out of range"));
    assert!(refused("0 */24 * * *").contains("out of range"));
    assert!(refused("*/x * * * *").contains("not a number"));
    assert!(refused("*/ * * * *").contains("not a number"));
}

#[test]
fn an_empty_list_part_is_refused() {
    for text in ["1,,2 * * * *", "1, * * * *", ",1 * * * *", "0 0 * * mon,"] {
        let why = refused(text);
        assert!(why.contains("empty part"), "{text:?}: {why}");
    }
}

#[test]
fn an_unknown_alias_is_refused() {
    for text in ["@reboot", "@every", "@", "@daily 5"] {
        let why = refused(text);
        assert!(why.contains("not a schedule name"), "{text:?}: {why}");
    }
}

#[test]
fn an_expression_past_the_longest_is_refused() {
    // Exactly the longest, padded with spaces, is taken.
    let longest = format!("{:<width$}", "0 0 * * *", width = MAX_CRON);
    assert_eq!(longest.len(), MAX_CRON);
    assert_eq!(cron(&longest), cron("0 0 * * *"));
    let longer = format!("{longest} ");
    assert!(refused(&longer).contains("longer than 200"));
    let list = vec!["1"; 150].join(",");
    assert!(refused(&format!("{list} * * * *")).contains("longer than"));
}

#[test]
fn both_days_restricted_match_either() {
    // The 13th, or any Friday.
    let c = cron("0 0 13 * 5");
    assert!(c.day(13, 2), "the 13th on a Tuesday");
    assert!(c.day(10, 5), "a Friday the 10th");
    assert!(c.day(13, 5), "a Friday the 13th");
    assert!(!c.day(10, 2), "neither");
}

#[test]
fn only_the_day_of_the_month_counts_when_the_weekday_is_a_star() {
    let c = cron("0 0 13 * *");
    assert!(c.days_restricted && !c.weekdays_restricted);
    for weekday in 0..7 {
        assert!(c.day(13, weekday));
        assert!(!c.day(10, weekday));
    }
}

#[test]
fn only_the_weekday_counts_when_the_day_of_the_month_is_a_star() {
    let c = cron("0 0 * * 5");
    assert!(!c.days_restricted && c.weekdays_restricted);
    for day in 1..=31 {
        assert!(c.day(day, 5));
        assert!(!c.day(day, 2));
    }
}

#[test]
fn a_stepped_star_makes_a_day_match_both_fields() {
    // The day of the month is `*/2`, so the OR rule does not apply: a day
    // must be odd and a Monday.
    let c = cron("0 0 */2 * 1");
    assert!(!c.days_restricted && c.weekdays_restricted);
    assert!(c.day(1, 1));
    assert!(!c.day(2, 1), "the 2nd is not one of `*/2`");
    assert!(!c.day(1, 2), "Tuesday is not Monday");
    assert!(!c.day(3, 4));
    // The other way round: the weekday is `*/2` (Sunday, Tuesday,
    // Thursday, Saturday) and the day the 15th.
    let c = cron("0 0 15 * */2");
    assert!(c.days_restricted && !c.weekdays_restricted);
    assert!(c.day(15, 2));
    assert!(!c.day(15, 1), "Monday is not one of `*/2`");
    assert!(!c.day(16, 0));
}

#[test]
fn a_stepped_star_alone_still_steps_the_days() {
    // With the other day field a plain `*`, `*/2` days of the month are
    // the odd days, and `*/2` days of the week are Sunday, Tuesday,
    // Thursday and Saturday.
    let c = cron("0 0 */2 * *");
    assert!(c.day(1, 3));
    assert!(!c.day(2, 4), "the 2nd is not one of `*/2`");
    let c = cron("0 0 * * */2");
    assert!(c.day(10, 2));
    assert!(!c.day(10, 1), "Monday is not one of `*/2`");
}
