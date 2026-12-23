//! Capped exponential backoff with jitter for archive range downloads.
//!
//! Archive transport reads are single-shot. This module owns the retry budget
//! for transfer and for non-download archive operations: connection drops,
//! selected transient HTTP statuses, and RateLimited waits that fit inside a
//! safe auto-retry ceiling. Longer provider cooldowns stay user-visible via
//! [`super::queue::DownloadFailure::RateLimited`].

use super::queue::{self, DownloadFailure, Phase};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Default for interactive operations such as browsing and binding.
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
            retry_persisted_cooldown(retry_after, now_unix, policy)
        }
        _ => RetryAction::GiveUp,
    }
}

/// In-process wait until a precise cooldown deadline. Never shortens the
/// advertised delay, and never jitters it.
pub(crate) fn retry_deadline_action(
    deadline: SystemTime,
    retryable: bool,
    policy: &DownloadRetryPolicy,
    attempt: u32,
    now: SystemTime,
) -> RetryAction {
    if attempt >= policy.max_retries || !retryable {
        return RetryAction::GiveUp;
    }
    let remaining = deadline.duration_since(now).unwrap_or(Duration::ZERO);
    if remaining > policy.max_auto_retry_after {
        RetryAction::GiveUp
    } else {
        RetryAction::Wait(remaining)
    }
}

fn retry_persisted_cooldown(
    retry_after: u64,
    now_unix: u64,
    policy: &DownloadRetryPolicy,
) -> RetryAction {
    let remaining = retry_after.saturating_sub(now_unix);
    if remaining == 0 {
        return RetryAction::Wait(Duration::ZERO);
    }
    let wait = Duration::from_secs(remaining);
    if wait > policy.max_auto_retry_after {
        RetryAction::GiveUp
    } else {
        RetryAction::Wait(wait)
    }
}

const CANCEL_POLL_STEP: Duration = Duration::from_millis(50);

pub(crate) fn sleep_cancellable(total: Duration, cancel: &AtomicBool) -> bool {
    let deadline = std::time::Instant::now() + total;
    loop {
        if cancel.load(Ordering::Acquire) {
            return false;
        }
        let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
            return true;
        };
        if remaining.is_zero() {
            return true;
        }
        std::thread::sleep(remaining.min(CANCEL_POLL_STEP));
    }
}

pub(crate) fn retry_source_op<T>(
    cancel: &AtomicBool,
    policy: DownloadRetryPolicy,
    mut jitter: impl FnMut() -> f64,
    mut on_retry: impl FnMut(u32, &str, Duration),
    mut now: impl FnMut() -> SystemTime,
    mut op: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    let mut attempt = 0u32;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        match op() {
            Ok(value) => return Ok(value),
            Err(err) => {
                if cancel.load(Ordering::Acquire) {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                let phase = queue::source_failure(&err);
                let retryable = super::download_issue_retryable(&err)
                    || (matches!(
                        phase,
                        Phase::DownloadFailed(DownloadFailure::Connection)
                    ) && super::download_issue_phase(&err).is_none());
                // The extended route-switch budget does not extend throttling.
                if matches!(phase, Phase::DownloadFailed(DownloadFailure::RateLimited { .. }))
                    && attempt >= MAX_TRANSIENT_RETRIES
                {
                    return Err(err);
                }
                let action = if let Some(deadline) = super::download_issue_deadline(&err) {
                    retry_deadline_action(deadline, retryable, &policy, attempt, now())
                } else {
                    retry_action(
                        phase,
                        retryable,
                        &policy,
                        attempt,
                        queue::unix_now(),
                        jitter(),
                    )
                };
                match action {
                    // Preserve ErrorKind and custom payloads for picker/auth
                    // callers. Download transfer maps failures at its boundary.
                    RetryAction::GiveUp => return Err(err),
                    RetryAction::Wait(wait) => {
                        on_retry(attempt + 1, retry_reason(phase), wait);
                        attempt += 1;
                        if !sleep_cancellable(wait, cancel) {
                            return Err(std::io::ErrorKind::Interrupted.into());
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn retry_source_op_default<T>(
    cancel: &AtomicBool,
    op: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    retry_logged(cancel, DownloadRetryPolicy::default(), unit_jitter, op)
}

// Keep active transfers alive through a route switch. Sampling the upper
// half of each backoff gives 30.5–61 seconds of total sleep on fast failures.
fn transfer_policy() -> DownloadRetryPolicy {
    DownloadRetryPolicy {
        max_retries: 6,
        ..DownloadRetryPolicy::default()
    }
}

pub(crate) fn retry_transfer_op<T>(
    cancel: &AtomicBool,
    op: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    let policy = transfer_policy();
    // Keep worker tests within the GPUI harness timeout without skipping retries.
    #[cfg(test)]
    let policy = DownloadRetryPolicy { max_delay: Duration::from_millis(10), ..policy };
    retry_logged(cancel, policy, || 0.5 + unit_jitter() * 0.5, op)
}

fn retry_logged<T>(
    cancel: &AtomicBool,
    policy: DownloadRetryPolicy,
    jitter: impl FnMut() -> f64,
    op: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    retry_source_op(
        cancel,
        policy,
        jitter,
        |attempt, reason, wait| {
            eprintln!(
                "[cloud-archive] transient {reason} retry {attempt}/{}; backing off {:.3}s",
                policy.max_retries,
                wait.as_secs_f64()
            );
        },
        SystemTime::now,
        op,
    )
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
    fn transfer_survives_a_route_switch_past_the_interactive_budget() {
        let policy = transfer_policy();
        let minimum: Duration = (0..policy.max_retries)
            .map(|attempt| backoff_delay(&policy, attempt, 0.5))
            .sum();
        assert!(minimum >= Duration::from_secs(30));
        let mut calls = 0;
        let bytes = retry_source_op(
            &AtomicBool::new(false),
            DownloadRetryPolicy { initial_delay: Duration::ZERO, ..policy },
            || 0.5,
            |_, _, _| {},
            SystemTime::now,
            || {
                calls += 1;
                match calls {
                    1..=4 => Err(std::io::ErrorKind::ConnectionAborted.into()),
                    5 => Err(super::super::provider_http_error(502, None).unwrap()),
                    6 => super::super::validate_range_response(
                        206, Some("bytes 0-7/8"), 3, &(0..8), 8, false,
                    ).map(|_| b"partial!"),
                    _ => Ok(b"complete"),
                }
            },
        ).unwrap();
        assert_eq!(bytes, b"complete");
        assert_eq!(calls, 7);
    }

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

    #[test]
    fn give_up_preserves_permission_and_reauthorization_errors() {
        let cancel = AtomicBool::new(false);
        let denied = retry_source_op_default(&cancel, || -> std::io::Result<()> {
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        })
        .unwrap_err();
        assert_eq!(denied.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(crate::cloud_archive::download_issue_phase(&denied).is_none());

        let reauth = retry_source_op_default(&cancel, || -> std::io::Result<()> {
            Err(maltoria_saves::remote::cloud::persist::reauthorize())
        })
        .unwrap_err();
        assert!(maltoria_saves::remote::cloud::persist::needs_reauthorization(&reauth));
        assert_eq!(reauth.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(crate::cloud_archive::download_issue_phase(&reauth).is_none());
    }

    #[test]
    fn precise_cooldown_survives_a_second_boundary() {
        let policy = DownloadRetryPolicy::default();
        let failed_at = UNIX_EPOCH + Duration::from_millis(100_900);
        let deadline = failed_at + Duration::from_secs(5);
        let decided_at = UNIX_EPOCH + Duration::from_secs(101);
        // Integer stamps would report 4s remaining and retry before 105.9s.
        assert_eq!(
            retry_deadline_action(deadline, true, &policy, 0, decided_at),
            RetryAction::Wait(Duration::from_millis(4_900))
        );
        assert_eq!(crate::cloud_archive::unix_secs_ceil(deadline), 106);
        assert_eq!(
            retry_deadline_action(
                deadline,
                true,
                &policy,
                0,
                deadline + Duration::from_millis(1)
            ),
            RetryAction::Wait(Duration::ZERO)
        );
        assert_eq!(
            retry_deadline_action(
                failed_at + Duration::from_secs(90),
                true,
                &policy,
                0,
                failed_at
            ),
            RetryAction::GiveUp
        );
    }
}
