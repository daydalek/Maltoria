//! Capped exponential backoff with full jitter for archive range downloads.
//!
//! Transport layers (`retry_graph_get`) already absorb short 429/503 bursts.
//! This module owns the next budget: connection drops, remaining 5xx, and
//! RateLimited waits that fit inside a safe auto-retry ceiling. Longer
//! provider cooldowns stay user-visible via [`super::queue::DownloadFailure::RateLimited`].

use super::queue::{DownloadFailure, Phase};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Attempts after the first try. Three retries → four total tries.
pub(crate) const MAX_TRANSIENT_RETRIES: u32 = 3;
pub(crate) const INITIAL_DELAY: Duration = Duration::from_secs(1);
pub(crate) const MAX_DELAY: Duration = Duration::from_secs(30);
/// Auto-wait ceiling for Retry-After / RateLimited. Longer waits surface to UI.
pub(crate) const MAX_AUTO_RETRY_AFTER: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DownloadRetryPolicy {
    pub max_retries: u32,
    pub initial_delay: Duration,
    pub max_delay: Duration,
    pub max_auto_retry_after: Duration,
}

impl Default for DownloadRetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: MAX_TRANSIENT_RETRIES,
            initial_delay: INITIAL_DELAY,
            max_delay: MAX_DELAY,
            max_auto_retry_after: MAX_AUTO_RETRY_AFTER,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RetryAction {
    /// Sleep this long (already jittered / Retry-After resolved), then retry.
    Wait(Duration),
    /// Do not retry; return the mapped failure to the caller.
    GiveUp,
}

/// Cap of `initial_delay * 2^attempt`, then full jitter in `[0, cap]`.
///
/// `jitter01` must be in `[0.0, 1.0]`. Tests pass a fixed value; production
/// draws from a non-cryptographic PRNG so concurrent range workers desync.
pub(crate) fn backoff_delay(policy: &DownloadRetryPolicy, attempt: u32, jitter01: f64) -> Duration {
    let jitter01 = jitter01.clamp(0.0, 1.0);
    let shift = attempt.min(16);
    let exp = policy
        .initial_delay
        .saturating_mul(1u32 << shift)
        .min(policy.max_delay);
    if exp.is_zero() {
        return Duration::ZERO;
    }
    let nanos = (exp.as_secs_f64() * jitter01 * 1_000_000_000.0).round() as u64;
    Duration::from_nanos(nanos).min(exp)
}

/// Parse a Retry-After header value: delta-seconds or IMF-fixdate HTTP-date.
/// Returns a relative wait from `now`, clamped to `max`. Malformed / huge /
/// past dates yield `None` so callers fall back to exponential backoff.
pub(crate) fn parse_retry_after(
    value: &str,
    now: SystemTime,
    max: Duration,
) -> Option<Duration> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(seconds) = value.parse::<u64>() {
        if seconds == u64::MAX {
            return None;
        }
        return Some(Duration::from_secs(seconds).min(max));
    }
    let deadline = parse_imf_fixdate(value)?;
    let wait = deadline.duration_since(now).ok()?;
    if wait.is_zero() {
        return None;
    }
    Some(wait.min(max))
}

/// Decide whether a source failure should be retried inside the transfer loop.
pub(crate) fn retry_action(
    phase: Phase,
    policy: &DownloadRetryPolicy,
    attempt: u32,
    now_unix: u64,
    jitter01: f64,
) -> RetryAction {
    if attempt >= policy.max_retries {
        return RetryAction::GiveUp;
    }
    match phase {
        Phase::DownloadFailed(DownloadFailure::Connection)
        | Phase::DownloadFailed(DownloadFailure::Provider) => {
            RetryAction::Wait(backoff_delay(policy, attempt, jitter01))
        }
        Phase::DownloadFailed(DownloadFailure::RateLimited { retry_after }) => {
            let remaining = retry_after.saturating_sub(now_unix);
            if remaining == 0 {
                return RetryAction::Wait(Duration::ZERO);
            }
            let wait = Duration::from_secs(remaining);
            if wait > policy.max_auto_retry_after {
                RetryAction::GiveUp
            } else {
                // Honor the provider delay exactly (already absolute). No extra
                // jitter: Retry-After is a floor, and workers share the stamp.
                RetryAction::Wait(wait)
            }
        }
        _ => RetryAction::GiveUp,
    }
}

pub(crate) fn retry_reason(phase: Phase) -> &'static str {
    match phase {
        Phase::DownloadFailed(DownloadFailure::Connection) => "connection",
        Phase::DownloadFailed(DownloadFailure::Provider) => "provider",
        Phase::DownloadFailed(DownloadFailure::RateLimited { .. }) => "rate_limited",
        _ => "other",
    }
}

/// Non-crypto unit jitter in `[0, 1)`.
pub(crate) fn unit_jitter() -> f64 {
    // SplitMix64 over a changing seed so parallel workers diverge quickly.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let tid = std::thread::current().id();
    let tid_bits = {
        // thread::ThreadId has no public integer; hash via format is fine here.
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        tid.hash(&mut h);
        h.finish()
    };
    let mut z = nanos ^ tid_bits ^ 0x9E37_79B9_7F4A_7C15;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 11) as f64 / ((1u64 << 53) as f64)
}

/// IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`) → `SystemTime`.
fn parse_imf_fixdate(value: &str) -> Option<SystemTime> {
    let rest = value.split_once(',')?.1.trim();
    let mut parts = rest.split_whitespace();
    let day: u32 = parts.next()?.parse().ok()?;
    let month = month_num(parts.next()?)?;
    let year: i32 = parts.next()?.parse().ok()?;
    let time = parts.next()?;
    let tz = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if !tz.eq_ignore_ascii_case("GMT") && !tz.eq_ignore_ascii_case("UTC") {
        return None;
    }
    let mut hm = time.split(':');
    let hour: u32 = hm.next()?.parse().ok()?;
    let min: u32 = hm.next()?.parse().ok()?;
    let sec: u32 = hm.next()?.parse().ok()?;
    if hm.next().is_some() || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let unix = civil_to_unix(year, month, day, hour, min, sec)?;
    Some(UNIX_EPOCH + Duration::from_secs(unix))
}

fn month_num(name: &str) -> Option<u32> {
    Some(match name {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    })
}

/// Howard Hinnant's civil-from-days inverse → Unix seconds.
fn civil_to_unix(y: i32, m: u32, d: u32, hh: u32, mm: u32, ss: u32) -> Option<u64> {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let m = m as i32;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d as i32 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy as u32;
    let days = (era as i64) * 146_097 + doe as i64 - 719_468;
    let secs = days
        .checked_mul(86_400)?
        .checked_add(hh as i64 * 3_600 + mm as i64 * 60 + ss as i64)?;
    u64::try_from(secs).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn exponential_backoff_grows_and_caps() {
        let policy = DownloadRetryPolicy::default();
        assert_eq!(backoff_delay(&policy, 0, 1.0), Duration::from_secs(1));
        assert_eq!(backoff_delay(&policy, 1, 1.0), Duration::from_secs(2));
        assert_eq!(backoff_delay(&policy, 2, 1.0), Duration::from_secs(4));
        assert_eq!(backoff_delay(&policy, 3, 1.0), Duration::from_secs(8));
        assert_eq!(backoff_delay(&policy, 10, 1.0), Duration::from_secs(30));
        assert_eq!(backoff_delay(&policy, 0, 0.0), Duration::ZERO);
        assert_eq!(backoff_delay(&policy, 1, 0.5), Duration::from_secs(1));
    }

    #[test]
    fn full_jitter_stays_in_bounds_and_avoids_lockstep() {
        let policy = DownloadRetryPolicy {
            initial_delay: Duration::from_secs(4),
            max_delay: Duration::from_secs(4),
            ..DownloadRetryPolicy::default()
        };
        let samples: BTreeSet<_> = (0..20)
            .map(|i| backoff_delay(&policy, 0, i as f64 / 19.0).as_millis())
            .collect();
        assert!(samples.iter().all(|&ms| ms <= 4_000));
        assert!(samples.len() > 5, "jitter must produce varied delays, got {samples:?}");
        assert_ne!(
            backoff_delay(&policy, 0, 0.25),
            backoff_delay(&policy, 0, 0.75)
        );
    }

    #[test]
    fn retry_after_delta_seconds_and_http_date_clamp() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let max = Duration::from_secs(30);
        assert_eq!(
            parse_retry_after("12", now, max),
            Some(Duration::from_secs(12))
        );
        assert_eq!(
            parse_retry_after("9999", now, max),
            Some(Duration::from_secs(30))
        );
        assert_eq!(parse_retry_after("inf", now, max), None);
        // 1_000_015 − 1_000_000 = 15s
        assert_eq!(
            parse_retry_after("Mon, 12 Jan 1970 13:46:55 GMT", now, max),
            Some(Duration::from_secs(15))
        );
        // Far-future date clamps.
        assert_eq!(
            parse_retry_after("Wed, 01 Jan 2020 00:00:00 GMT", now, max),
            Some(Duration::from_secs(30))
        );
        // Past date → None.
        assert_eq!(
            parse_retry_after("Thu, 01 Jan 1970 00:00:00 GMT", now, max),
            None
        );
    }

    #[test]
    fn classifies_transient_versus_permanent() {
        let policy = DownloadRetryPolicy::default();
        let now = 1_000u64;
        assert_eq!(
            retry_action(
                Phase::DownloadFailed(DownloadFailure::Connection),
                &policy,
                0,
                now,
                1.0
            ),
            RetryAction::Wait(Duration::from_secs(1))
        );
        assert_eq!(
            retry_action(
                Phase::DownloadFailed(DownloadFailure::Provider),
                &policy,
                1,
                now,
                1.0
            ),
            RetryAction::Wait(Duration::from_secs(2))
        );
        assert_eq!(
            retry_action(
                Phase::DownloadFailed(DownloadFailure::RateLimited {
                    retry_after: now + 10
                }),
                &policy,
                0,
                now,
                1.0
            ),
            RetryAction::Wait(Duration::from_secs(10))
        );
        assert_eq!(
            retry_action(
                Phase::DownloadFailed(DownloadFailure::RateLimited {
                    retry_after: now + 90
                }),
                &policy,
                0,
                now,
                1.0
            ),
            RetryAction::GiveUp
        );
        assert_eq!(
            retry_action(Phase::NeedsLogin, &policy, 0, now, 1.0),
            RetryAction::GiveUp
        );
        assert_eq!(
            retry_action(Phase::SourceChanged, &policy, 0, now, 1.0),
            RetryAction::GiveUp
        );
        assert_eq!(
            retry_action(
                Phase::DownloadFailed(DownloadFailure::Integrity),
                &policy,
                0,
                now,
                1.0
            ),
            RetryAction::GiveUp
        );
        assert_eq!(
            retry_action(
                Phase::DownloadFailed(DownloadFailure::Connection),
                &policy,
                3,
                now,
                1.0
            ),
            RetryAction::GiveUp
        );
    }
}
