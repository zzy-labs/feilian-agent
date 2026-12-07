//! Retry classification and exponential backoff for transient LLM errors.

use std::time::Duration;

const BASE_DELAY_MS: u64 = 500;
const MAX_DELAY_MS: u64 = 16_000;

/// HTTP status codes worth retrying with backoff.
pub fn is_retryable_status(status: u16) -> bool {
    matches!(status, 408 | 409 | 429 | 500 | 502 | 503 | 504 | 529)
}

/// Compute delay for `attempt` (0-indexed), respecting `Retry-After` seconds if present.
pub fn retry_delay(attempt: u32, retry_after_secs: Option<u64>) -> Duration {
    if let Some(secs) = retry_after_secs {
        return Duration::from_secs(secs.clamp(1, 60));
    }
    let exp = BASE_DELAY_MS.saturating_mul(1_u64 << attempt.min(5));
    Duration::from_millis(exp.min(MAX_DELAY_MS))
}

/// Parse an integer `Retry-After` header value.
pub fn parse_retry_after(header_value: Option<&str>) -> Option<u64> {
    header_value?.trim().parse::<u64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_transient_statuses() {
        assert!(is_retryable_status(429));
        assert!(is_retryable_status(529));
        assert!(is_retryable_status(503));
        assert!(!is_retryable_status(400));
        assert!(!is_retryable_status(401));
    }

    #[test]
    fn retry_after_overrides_exponential_backoff() {
        assert_eq!(retry_delay(0, None), Duration::from_millis(500));
        assert_eq!(retry_delay(2, None), Duration::from_millis(2000));
        assert_eq!(retry_delay(0, Some(7)), Duration::from_secs(7));
    }
}
