//! Dates as people read them: in the application's time zone.

use laravel::time::tz::TimeZone;
use laravel::time::{Timestamp, ZonedDateTime};

use otwdesign_admin::time_zone;

use crate::config::MediaConfig;

/// The application's time zone.
#[derive(Debug, Clone)]
pub(crate) struct Zone(TimeZone);

impl Zone {
    /// The zone `name` names in the time zone database, such as `Europe/Rome`.
    pub(crate) fn named(name: &str) -> Option<Self> {
        TimeZone::get(name).ok().map(Self)
    }

    /// The zone the application is set to: this package's own, or the site's where it has none. An unknown name stops the
    /// application when it starts, so here it never stands for the site's.
    pub(crate) fn of_application() -> Self {
        let config = laravel::config::config();

        Self::named(&config.section::<MediaConfig>().timezone).unwrap_or_else(|| Self(time_zone()))
    }

    fn local(&self, at: Timestamp) -> ZonedDateTime {
        at.to_zoned_datetime(self.0.clone())
    }

    /// `at` as a list shows it, in WordPress's form: `2026/12/22 at 2:30 pm`.
    pub(crate) fn shown(&self, at: Timestamp) -> String {
        self.local(at).strftime("%Y/%m/%d at %-I:%M %P").to_string()
    }

    /// The year and month `at` falls in, as one number: 202612.
    pub(crate) fn month(&self, at: Timestamp) -> i32 {
        let local = self.local(at);

        i32::from(local.year()) * 100 + i32::from(local.month())
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A month number such as 202612 as the "All dates" filter names it: `December 2026`.
pub(crate) fn month_label(month: i32) -> Option<String> {
    let name = MONTHS.get(usize::try_from(month.rem_euclid(100) - 1).ok()?)?;

    Some(format!("{name} {}", month.div_euclid(100)))
}

/// A month number as the filter's value in the address: `2026-12`.
pub(crate) fn month_key(month: i32) -> String {
    format!("{:04}-{:02}", month.div_euclid(100), month.rem_euclid(100))
}

/// The month number a filter value names, when it is one the filter could have offered.
pub(crate) fn month_from_key(key: &str) -> Option<i32> {
    let (year, month) = key.split_once('-')?;
    let plain = |text: &str, length: usize| text.len() == length && text.bytes().all(|byte| byte.is_ascii_digit());
    if !plain(year, 4) || !plain(month, 2) {
        return None;
    }
    let (year, month): (i32, i32) = (year.parse().ok()?, month.parse().ok()?);

    (1..=12).contains(&month).then_some(year * 100 + month)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moment(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    #[test]
    fn a_month_is_the_one_the_applications_zone_is_in() {
        let rome = Zone::named("Europe/Rome").unwrap();
        let utc = Zone::named("UTC").unwrap();
        let new_year = moment("2026-12-31T23:30:00Z");

        // Half an hour before midnight in UTC is already January in Rome.
        assert_eq!(utc.month(new_year), 202_612);
        assert_eq!(rome.month(new_year), 202_701);
        assert_eq!(rome.shown(moment("2026-12-22T13:30:00Z")), "2026/12/22 at 2:30 pm");
        assert_eq!(month_label(202_612).as_deref(), Some("December 2026"));
        assert_eq!(month_label(202_613), None);
        assert_eq!(month_label(202_600), None);
        assert_eq!(month_key(202_701), "2027-01");
        assert_eq!(month_from_key("2027-01"), Some(202_701));
        for wrong in [
            "",
            "2027",
            "2027-1",
            "2027-13",
            "2027-00",
            "27-01",
            "2027-01-01",
            "+027-01",
            "2027-0x",
        ] {
            assert_eq!(month_from_key(wrong), None, "{wrong:?}");
        }
        assert!(Zone::named("Mars/Olympus").is_none());
    }
}
