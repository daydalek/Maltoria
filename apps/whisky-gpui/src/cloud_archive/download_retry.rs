//! Capped exponential backoff with full jitter for archive range downloads.
//!
//! Archive transport reads are single-shot. This module owns the retry budget:
//! connection drops, selected transient HTTP statuses, and RateLimited waits
//! that fit inside a safe auto-retry ceiling. Longer provider cooldowns stay
//! user-visible via [`super::queue::DownloadFailure::RateLimited`].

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

/// Decide whether a source failure should be retried inside the transfer loop.
///
/// `retryable` is explicit eligibility. The UI `Phase` / `DownloadFailure`
/// label is not enough: generic Provider also covers permanent or malformed
/// responses.
pub(crate) fn retry_action(
    phase: Phase,
    retryable: bool,
    policy: &DownloadRetryPolicy,
    attempt: u32,
    now_unix: u64,
    jitter01: f64,
) -> RetryAction {
    if attempt >= policy.max_retries || !retryable {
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
                // Do not retry before the server deadline.
                RetryAction::GiveUp
            } else {
                // Honor the provider delay exactly. No jitter on Retry-After.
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
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let tid = std::thread::current().id();
    let tid_bits = {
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
    fn classifies_transient_versus_permanent() {
        let policy = DownloadRetryPolicy::default();
        let now = 1_000u64;
        assert_eq!(
            retry_action(
                Phase::DownloadFailed(DownloadFailure::Connection),
                true,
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
                true,
                &policy,
                1,
                now,
                1.0
            ),
            RetryAction::Wait(Duration::from_secs(2))
        );
        assert_eq!(
            retry_action(
                Phase::DownloadFailed(DownloadFailure::Provider),
                false,
                &policy,
                0,
                now,
                1.0
            ),
            RetryAction::GiveUp
        );
        assert_eq!(
            retry_action(
                Phase::DownloadFailed(DownloadFailure::RateLimited {
                    retry_after: now + 10
                }),
                true,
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
                true,
                &policy,
                0,
                now,
                1.0
            ),
            RetryAction::GiveUp
        );
        assert_eq!(
            retry_action(Phase::NeedsLogin, true, &policy, 0, now, 1.0),
            RetryAction::GiveUp
        );
        assert_eq!(
            retry_action(Phase::SourceChanged, true, &policy, 0, now, 1.0),
            RetryAction::GiveUp
        );
        assert_eq!(
            retry_action(
                Phase::DownloadFailed(DownloadFailure::Integrity),
                true,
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
                true,
                &policy,
                3,
                now,
                1.0
            ),
            RetryAction::GiveUp
        );
    }
}
