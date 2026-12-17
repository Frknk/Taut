//! Per-tenant rate limiting for Stripe Checkout and Customer Portal sessions.
//!
//! Uses fixed one-minute windows in Redis (`rl:billing:{action}:{tenant}:{minute}`). When
//! Redis is unreachable or slower than [`REDIS_TIMEOUT`], requests fail open so Redis never
//! blocks billing operations.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use taut_http::AppError;
use uuid::Uuid;

const WINDOW_SECS: u64 = 60;
/// Maximum time waiting for Redis before letting the request pass uncounted.
pub const REDIS_TIMEOUT: Duration = Duration::from_millis(250);

/// Billing mutation subject to rate limiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillingAction {
    /// `POST /v1/billing/checkout`
    Checkout,
    /// `POST /v1/billing/portal`
    Portal,
}

impl BillingAction {
    const fn label(self) -> &'static str {
        match self {
            Self::Checkout => "checkout",
            Self::Portal => "portal",
        }
    }
}

/// Counts Checkout and Portal session requests per tenant in Redis.
#[derive(Clone)]
pub struct BillingLimiter {
    redis: ConnectionManager,
}

impl BillingLimiter {
    /// Limiter that connects on first use with short timeouts.
    pub fn lazy(url: &str) -> redis::RedisResult<Self> {
        let config = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(REDIS_TIMEOUT))
            .set_response_timeout(Some(REDIS_TIMEOUT))
            .set_number_of_retries(1);
        let redis = redis::Client::open(url)?.get_connection_manager_lazy(config)?;
        Ok(Self { redis })
    }

    /// Records one `action` request for `tenant_id`; returns `429` once the window exceeds
    /// `budget` (`0` disables limiting).
    pub async fn hit(
        &self,
        tenant_id: Uuid,
        action: BillingAction,
        budget: u64,
    ) -> Result<(), AppError> {
        if budget == 0 {
            return Ok(());
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let (key, retry_after_secs) = window(tenant_id, action, now);
        let mut redis = self.redis.clone();
        let counted = tokio::time::timeout(
            REDIS_TIMEOUT,
            redis::pipe()
                .atomic()
                .cmd("INCR")
                .arg(&key)
                .cmd("EXPIRE")
                .arg(&key)
                .arg(WINDOW_SECS)
                .arg("NX")
                .ignore()
                .query_async::<(u64,)>(&mut redis),
        )
        .await;
        match counted {
            Ok(Ok((count,))) if count > budget => {
                metrics::counter!("billing_rate_limited_total", "action" => action.label())
                    .increment(1);
                Err(AppError::TooManyRequests { retry_after_secs })
            }
            Ok(Ok(_)) => Ok(()),
            Ok(Err(err)) => {
                unavailable(&err.to_string());
                Ok(())
            }
            Err(_) => {
                unavailable("timed out");
                Ok(())
            }
        }
    }
}

fn unavailable(error: &str) {
    tracing::warn!(
        error,
        "billing rate limit unavailable; request passes uncounted"
    );
    metrics::counter!("billing_rate_limit_errors_total").increment(1);
}

/// Redis key and remaining seconds for the minute window containing `now`.
pub fn window(tenant_id: Uuid, action: BillingAction, now: u64) -> (String, u64) {
    let minute = now / WINDOW_SECS;
    let key = format!("rl:billing:{}:{tenant_id}:{minute}", action.label());
    (key, WINDOW_SECS - now % WINDOW_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TENANT: Uuid = Uuid::from_u128(0x0192_b4a8_0000_7000_8000_0000_0000_0001);

    #[test]
    fn windows_separate_checkout_and_portal_per_minute() {
        assert_eq!(
            window(TENANT, BillingAction::Checkout, 1_700_000_040),
            (
                "rl:billing:checkout:0192b4a8-0000-7000-8000-000000000001:28333334".to_owned(),
                60
            )
        );
        assert_eq!(
            window(TENANT, BillingAction::Portal, 1_700_000_099),
            (
                "rl:billing:portal:0192b4a8-0000-7000-8000-000000000001:28333334".to_owned(),
                1
            )
        );
    }
}
