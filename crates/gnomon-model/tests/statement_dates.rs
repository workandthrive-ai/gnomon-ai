//! The layout of a stated date's period (ADR-0008), which the merge function
//! and the reference model share and so cannot check for each other.

use gnomon_model::statement::{Instant, Period, Precision};
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use proptest::prelude::*;

fn instant(s: &str) -> Instant {
    let t: Timestamp = s.parse().expect("a timestamp");
    Instant::from_microsecond(t.as_microsecond()).expect("in range")
}

/// Asserts the first and the last instant of the period that `inside` is in.
#[track_caller]
fn lays_out(inside: &str, precision: Precision, first: &str, last: &str) {
    let period = Period::containing(instant(inside), precision);
    assert_eq!(period.precision(), precision);
    assert_eq!(period.start(), instant(first), "first instant");
    assert_eq!(period.last(), instant(last), "last instant");
}

#[test]
fn a_day_runs_from_midnight_to_the_last_microsecond_in_utc() {
    lays_out(
        "2024-03-15T23:59:59.999999Z",
        Precision::Day,
        "2024-03-15T00:00:00Z",
        "2024-03-15T23:59:59.999999Z",
    );
}

#[test]
fn a_month_runs_to_the_end_of_its_last_day() {
    lays_out(
        "2024-02-15T12:00:00Z",
        Precision::Month,
        "2024-02-01T00:00:00Z",
        "2024-02-29T23:59:59.999999Z",
    );
    lays_out(
        "2023-12-31T00:00:00Z",
        Precision::Month,
        "2023-12-01T00:00:00Z",
        "2023-12-31T23:59:59.999999Z",
    );
}

#[test]
fn a_century_is_a_leap_year_only_every_four_hundred_years() {
    for (inside, last) in [
        ("1900-02-10T00:00:00Z", "1900-02-28T23:59:59.999999Z"),
        ("2000-02-10T00:00:00Z", "2000-02-29T23:59:59.999999Z"),
        ("2100-02-10T00:00:00Z", "2100-02-28T23:59:59.999999Z"),
    ] {
        let first = inside.replace("-10T", "-01T");
        lays_out(inside, Precision::Month, &first, last);
    }
}

#[test]
fn a_year_runs_from_january_to_december() {
    lays_out(
        "1969-07-20T20:17:40Z",
        Precision::Year,
        "1969-01-01T00:00:00Z",
        "1969-12-31T23:59:59.999999Z",
    );
}

#[test]
fn an_instant_is_its_own_period() {
    let at = "2024-03-15T10:00:00.000001Z";
    lays_out(at, Precision::Instant, at, at);
}

#[test]
fn an_instant_is_refused_outside_the_years_it_covers() {
    let year = |i: Instant| Period::containing(i, Precision::Year);
    assert_eq!(year(Instant::MIN).start(), Instant::MIN);
    assert_eq!(year(Instant::MAX).last(), Instant::MAX);
    assert_eq!(
        Instant::from_microsecond(Instant::MIN.microsecond() - 1),
        None
    );
    assert_eq!(
        Instant::from_microsecond(Instant::MAX.microsecond() + 1),
        None
    );
    // Every time gnomon takes is one.
    for t in [Timestamp::MIN, Timestamp::MAX] {
        instant(&t.to_string());
    }
}

/// The start of a day, as jiff has it.
fn midnight(date: Date) -> i64 {
    TimeZone::UTC
        .to_timestamp(DateTime::from(date))
        .expect("in range")
        .as_microsecond()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(20_000))]

    /// jiff's calendar is the independent source. Its range ends inside the
    /// first and last year, so those are left to the test above.
    #[test]
    fn periods_are_those_of_the_calendar(
        us in midnight(Date::constant(-9998, 1, 1))..midnight(Date::constant(9999, 1, 1)),
    ) {
        let at = Instant::from_microsecond(us).unwrap();
        let date = TimeZone::UTC
            .to_datetime(Timestamp::from_microsecond(us).unwrap())
            .date();
        for (precision, first, next) in [
            (Precision::Day, date, date.checked_add(1.day()).unwrap()),
            (
                Precision::Month,
                date.first_of_month(),
                date.first_of_month().checked_add(1.month()).unwrap(),
            ),
            (
                Precision::Year,
                date.first_of_year(),
                date.first_of_year().checked_add(1.year()).unwrap(),
            ),
        ] {
            let period = Period::containing(at, precision);
            prop_assert_eq!(period.start().microsecond(), midnight(first));
            prop_assert_eq!(period.last().microsecond(), midnight(next) - 1);
            prop_assert!(period.contains(at));
            prop_assert!(!period.contains(period.start().just_before()));
        }
    }
}
