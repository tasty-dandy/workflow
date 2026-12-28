//! Date-heure du moteur et horloge injectable.

use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

use jiff::civil::DateTime;
use jiff::tz::Offset;

/// Date-heure ISO 8601, avec ou sans fuseau.
///
/// Le fuseau de l'émetteur est conservé tel quel : une date lue puis
/// réécrite garde la même forme. Une date sans fuseau et une date avec
/// fuseau ne sont pas comparables.
#[derive(Debug, Clone, Copy)]
pub struct Moment {
    local: DateTime,
    offset: Option<Offset>,
}

impl Moment {
    /// L'instant présent, en UTC.
    pub fn now() -> Self {
        let now = jiff::Timestamp::now();
        // La précision du moteur est la microseconde.
        let now = jiff::Timestamp::from_microsecond(now.as_microsecond()).unwrap_or(now);
        Self {
            local: Offset::UTC.to_datetime(now),
            offset: Some(Offset::UTC),
        }
    }

    /// Lit une date ISO 8601 (`2026-01-31`, `2026-01-31T10:00:00Z`,
    /// `2026-01-31 10:00:00.5+02:00`…). `None` si le texte n'en est pas une.
    pub fn parse(text: &str) -> Option<Self> {
        let mut scan = Scan(text.as_bytes());
        let year = scan.digits(4)?;
        let extended = scan.eat(b'-');
        let month = scan.digits(2)?;
        if extended && !scan.eat(b'-') {
            return None;
        }
        let day = scan.digits(2)?;
        let (mut hour, mut minute, mut second, mut nanos) = (0, 0, 0, 0);
        let mut offset = None;
        if !scan.0.is_empty() {
            // Un séparateur quelconque (« T », espace…), puis l'heure.
            let separator = std::str::from_utf8(scan.0).ok()?.chars().next()?;
            scan.0 = &scan.0[separator.len_utf8()..];
            hour = scan.digits(2)?;
            let extended = scan.eat(b':');
            if extended || scan.next_is_digit() {
                minute = scan.digits(2)?;
                if (extended && scan.eat(b':')) || (!extended && scan.next_is_digit()) {
                    second = scan.digits(2)?;
                    if scan.eat(b'.') || scan.eat(b',') {
                        nanos = scan.fraction()?;
                    }
                }
            }
            offset = scan.offset()?;
        }
        if !scan.0.is_empty() {
            return None;
        }
        let local = DateTime::new(
            i16::try_from(year).ok()?,
            i8::try_from(month).ok()?,
            i8::try_from(day).ok()?,
            i8::try_from(hour).ok()?,
            i8::try_from(minute).ok()?,
            i8::try_from(second).ok()?,
            nanos,
        )
        .ok()?;
        Some(Self { local, offset })
    }

    /// Vrai si la date porte un fuseau.
    pub fn has_offset(&self) -> bool {
        self.offset.is_some()
    }

    /// La même date, lue en UTC si elle n'a pas de fuseau.
    #[must_use]
    pub fn or_utc(mut self) -> Self {
        self.offset.get_or_insert(Offset::UTC);
        self
    }

    /// La date-heure locale, sans son fuseau.
    pub fn local(&self) -> DateTime {
        self.local
    }

    /// Secondes écoulées de `self` à `end` ; `None` si une seule des deux
    /// dates porte un fuseau.
    pub fn seconds_until(&self, end: &Self) -> Option<f64> {
        if self.has_offset() != end.has_offset() {
            return None;
        }
        Some(end.instant().duration_since(self.instant()).as_secs_f64())
    }

    /// Date-heure ramenée à UTC, comparable entre dates de même nature.
    fn instant(&self) -> DateTime {
        let seconds = self.offset.map_or(0, Offset::seconds);
        self.local
            .saturating_sub(jiff::SignedDuration::from_secs(seconds.into()))
    }
}

impl PartialEq for Moment {
    fn eq(&self, other: &Self) -> bool {
        self.partial_cmp(other) == Some(Ordering::Equal)
    }
}

impl PartialOrd for Moment {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        (self.has_offset() == other.has_offset()).then(|| self.instant().cmp(&other.instant()))
    }
}

impl fmt::Display for Moment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let d = self.local;
        write!(
            f,
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            d.year(),
            d.month(),
            d.day(),
            d.hour(),
            d.minute(),
            d.second()
        )?;
        let micros = d.subsec_nanosecond() / 1000;
        if micros != 0 {
            write!(f, ".{micros:06}")?;
        }
        if let Some(offset) = self.offset {
            let seconds = offset.seconds();
            let sign = if seconds < 0 { '-' } else { '+' };
            let s = seconds.unsigned_abs();
            write!(f, "{sign}{:02}:{:02}", s / 3600, s / 60 % 60)?;
            if s % 60 != 0 {
                write!(f, ":{:02}", s % 60)?;
            }
        }
        Ok(())
    }
}

struct Scan<'a>(&'a [u8]);

impl Scan<'_> {
    fn eat(&mut self, byte: u8) -> bool {
        let found = self.0.first() == Some(&byte);
        if found {
            self.0 = &self.0[1..];
        }
        found
    }

    fn next_is_digit(&self) -> bool {
        self.0.first().is_some_and(u8::is_ascii_digit)
    }

    fn digits(&mut self, count: usize) -> Option<i32> {
        let (head, tail) = self.0.split_at_checked(count)?;
        if !head.iter().all(u8::is_ascii_digit) {
            return None;
        }
        self.0 = tail;
        Some(head.iter().fold(0, |n, d| n * 10 + i32::from(d - b'0')))
    }

    /// Fraction de seconde, tronquée à la microseconde, en nanosecondes.
    fn fraction(&mut self) -> Option<i32> {
        let (mut value, mut count) = (0, 0);
        while self.next_is_digit() {
            let digit = self.digits(1)?;
            if count < 6 {
                value = value * 10 + digit;
            }
            count += 1;
        }
        if count == 0 {
            return None;
        }
        Some((count..6).fold(value, |n, _| n * 10) * 1000)
    }

    /// `None` = fuseau mal écrit ; `Some(None)` = pas de fuseau.
    fn offset(&mut self) -> Option<Option<Offset>> {
        if self.0.is_empty() {
            return Some(None);
        }
        if self.eat(b'Z') || self.eat(b'z') {
            return Some(Some(Offset::UTC));
        }
        let sign = if self.eat(b'-') {
            -1
        } else if self.eat(b'+') {
            1
        } else {
            return None;
        };
        let mut seconds = self.digits(2)? * 3600;
        if self.eat(b':') || self.next_is_digit() {
            seconds += self.digits(2)? * 60;
            if self.eat(b':') || self.next_is_digit() {
                seconds += self.digits(2)?;
            }
        }
        (seconds < 86_400).then_some(())?;
        Some(Some(Offset::from_seconds(sign * seconds).ok()?))
    }
}

/// Horloge du moteur, remplaçable pour figer le temps dans les tests.
#[derive(Clone)]
pub struct Clock(Arc<dyn Fn() -> Moment + Send + Sync>);

impl Clock {
    /// L'horloge du système (UTC).
    pub fn system() -> Self {
        Self::new(Moment::now)
    }

    /// Une horloge fournie par l'application.
    pub fn new(source: impl Fn() -> Moment + Send + Sync + 'static) -> Self {
        Self(Arc::new(source))
    }

    /// Une horloge arrêtée sur `moment`.
    pub fn fixed(moment: Moment) -> Self {
        Self::new(move || moment)
    }

    /// L'instant présent selon cette horloge.
    pub fn now(&self) -> Moment {
        (self.0)()
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::system()
    }
}

impl fmt::Debug for Clock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Clock")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iso(text: &str) -> Option<String> {
        Moment::parse(text).map(|m| m.to_string())
    }

    #[test]
    fn reads_and_writes_iso_dates() {
        for (text, expected) in [
            ("2026-01-31", "2026-01-31T00:00:00"),
            ("2026-01-31T10:00:00Z", "2026-01-31T10:00:00+00:00"),
            (
                "2026-01-31 10:00:00.5+02:00",
                "2026-01-31T10:00:00.500000+02:00",
            ),
            ("20260131T1000", "2026-01-31T10:00:00"),
            (
                "2026-01-31T10:00:00.123456789-0330",
                "2026-01-31T10:00:00.123456-03:30",
            ),
        ] {
            assert_eq!(iso(text).as_deref(), Some(expected), "{text}");
        }
        for text in [
            "",
            "demain",
            "2026-13-01",
            "2026-01-31T",
            "2026-01-31T10:00x",
            "2026-1-3",
        ] {
            assert_eq!(iso(text), None, "{text}");
        }
    }

    #[test]
    fn compares_across_offsets_but_not_with_naive_dates() {
        let (Some(paris), Some(utc), Some(naive)) = (
            Moment::parse("2026-01-31T12:00:00+02:00"),
            Moment::parse("2026-01-31T10:00:00Z"),
            Moment::parse("2026-01-31T10:00:00"),
        ) else {
            panic!("dates")
        };
        assert_eq!(paris, utc);
        assert_ne!(naive, utc);
        assert_eq!(naive.partial_cmp(&utc), None);
        assert_eq!(naive.or_utc(), utc);
    }
}
