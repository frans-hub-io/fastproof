//! Arithmetic on the times of results. Reports hold any number, so nothing here overflows.

/// The longest duration of a result or a step that is believed: ten years.
pub const MAX_DURATION_MS: i64 = 10 * 366 * 86_400_000;
/// The last millisecond of the year 9999.
pub const MAX_TIME_MS: i64 = 253_402_300_799_999;

/// A duration as it is stored: `None` when it is negative or longer than
/// [`MAX_DURATION_MS`].
pub fn duration(ms: i64) -> Option<i64> {
    (0..=MAX_DURATION_MS).contains(&ms).then_some(ms)
}

/// Milliseconds from `start` to `stop`; `None` when `stop` is earlier or the span is not a
/// [`duration`].
pub fn span(start: i64, stop: i64) -> Option<i64> {
    stop.checked_sub(start).and_then(duration)
}

/// The end of something that began at `start` and took `ms`; `None` when `ms` is not a
/// [`duration`] or the end is outside the years 1970 to 9999.
pub fn end(start: i64, ms: i64) -> Option<i64> {
    let e = start.checked_add(duration(ms)?)?;
    (0..=MAX_TIME_MS).contains(&e).then_some(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_overflows() {
        assert_eq!(span(1, 5), Some(4));
        assert_eq!(span(5, 5), Some(0));
        assert_eq!(span(5, 1), None);
        assert_eq!(span(i64::MIN, i64::MAX), None);
        assert_eq!(span(-1, i64::MAX), None);
        assert_eq!(span(0, MAX_DURATION_MS + 1), None);
        assert_eq!(end(1_700_000_000_000, 5), Some(1_700_000_000_005));
        assert_eq!(end(i64::MAX, 1), None);
        assert_eq!(end(0, i64::MAX), None);
        assert_eq!(end(0, -1), None);
        assert_eq!(end(-10, 1), None);
        assert_eq!(duration(-1), None);
        assert_eq!(duration(0), Some(0));
    }
}
