//! Domain types shared by Taut services.
//!
//! Everything here is plain data with no I/O: what a monitor is, the states it can be in, the
//! events services exchange and the rules that more than one service must apply the same way. Enums are stored as `text`
//! in PostgreSQL and serialized in lowercase, so the database, the API and the bus agree on
//! the spelling.

pub mod events;
pub mod net;

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// What a monitor checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum MonitorKind {
    /// HTTP(S) request; healthy when the status code matches.
    Http,
    /// HTTP(S) request; healthy when the status matches and the body contains a keyword.
    Keyword,
    /// TCP connection to `host:port`.
    Tcp,
    /// Inbound: the monitored job pings Taut, and silence is the failure.
    Heartbeat,
}

impl MonitorKind {
    /// Every kind, in the order the UI lists them.
    pub const ALL: [Self; 4] = [Self::Http, Self::Keyword, Self::Tcp, Self::Heartbeat];

    /// Lowercase name, as stored and serialized.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Keyword => "keyword",
            Self::Tcp => "tcp",
            Self::Heartbeat => "heartbeat",
        }
    }

    /// Whether the check is an HTTP request (`http` or `keyword`).
    pub const fn is_http(self) -> bool {
        matches!(self, Self::Http | Self::Keyword)
    }
}

impl fmt::Display for MonitorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Health of a monitor as shown to users.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum MonitorStatus {
    /// No conclusive result yet: just created, or a heartbeat that never pinged.
    Pending,
    /// Last conclusive result was healthy.
    Up,
    /// An incident is open.
    Down,
    /// Paused by the user; not checked.
    Paused,
}

impl MonitorStatus {
    /// Lowercase name, as stored and serialized.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Up => "up",
            Self::Down => "down",
            Self::Paused => "paused",
        }
    }
}

impl fmt::Display for MonitorStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Percentage of healthy checks, `None` when there were none. Used by every uptime figure
/// (panel, status page) so they always agree.
pub fn uptime_percent(checks: i64, failures: i64) -> Option<f64> {
    if checks <= 0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)] // counts far below 2^52
    let ratio = (checks - failures.clamp(0, checks)) as f64 / checks as f64;
    Some(ratio * 100.0)
}

/// Where an alert goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum ChannelKind {
    /// Email through SMTP; config `{"to": "ops@example.com"}`.
    Email,
    /// Generic webhook with the full JSON event; config `{"url": "https://..."}`.
    Webhook,
    /// Discord incoming webhook (`{"content": ...}`); config `{"url": "https://..."}`.
    Discord,
    /// Slack incoming webhook (`{"text": ...}`); config `{"url": "https://..."}`.
    Slack,
}

impl ChannelKind {
    /// Lowercase name, as stored and serialized.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Webhook => "webhook",
            Self::Discord => "discord",
            Self::Slack => "slack",
        }
    }
}

impl fmt::Display for ChannelKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Commercial plan of a tenant; sets its quotas (`docs/adr/0012`, `docs/adr/0017`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Plan {
    /// The default plan of every new tenant.
    Free,
    /// First paid plan.
    Pro,
    /// Largest plan.
    Business,
}

impl Plan {
    /// Every plan, from the smallest to the largest.
    pub const ALL: [Self; 3] = [Self::Free, Self::Pro, Self::Business];

    /// Lowercase name, as stored and serialized.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Pro => "pro",
            Self::Business => "business",
        }
    }

    /// Reference monthly price in USD cents (`0` for free, `1900` for pro, `4900` for business).
    pub const fn monthly_price_usd_cents(self) -> u32 {
        match self {
            Self::Free => 0,
            Self::Pro => 1_900,
            Self::Business => 4_900,
        }
    }

    /// Maximum number of monitors that are not heartbeats.
    pub const fn monitor_quota(self) -> i64 {
        match self {
            Self::Free => 10,
            Self::Pro => 50,
            Self::Business => 200,
        }
    }

    /// Maximum number of heartbeat monitors.
    pub const fn heartbeat_quota(self) -> i64 {
        match self {
            Self::Free => 10,
            Self::Pro => 50,
            Self::Business => 200,
        }
    }

    /// Maximum number of API keys that are not revoked.
    pub const fn api_key_quota(self) -> i64 {
        match self {
            Self::Free | Self::Pro => 20,
            Self::Business => 50,
        }
    }

    /// Requests per minute the tenant's API keys may make, together (docs/taut.md).
    pub const fn api_key_requests_per_minute(self) -> u64 {
        match self {
            Self::Free => 60,
            Self::Pro => 300,
            Self::Business => 600,
        }
    }

    /// Requests per minute the panel may make for the tenant, all members and tabs together:
    /// a monitor's page alone polls about 20 times a minute.
    pub const fn panel_requests_per_minute(self) -> u64 {
        match self {
            Self::Free => 600,
            Self::Pro => 1_200,
            Self::Business => 3_000,
        }
    }

    /// Every quota of the plan, as the panel shows it.
    pub const fn limits(self) -> PlanLimits {
        PlanLimits {
            monitors: self.monitor_quota(),
            heartbeats: self.heartbeat_quota(),
            api_keys: self.api_key_quota(),
            api_key_requests_per_minute: self.api_key_requests_per_minute(),
            panel_requests_per_minute: self.panel_requests_per_minute(),
        }
    }
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when parsing an unknown [`Plan`] name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsePlanError(String);

impl fmt::Display for ParsePlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown plan: {}", self.0)
    }
}

impl std::error::Error for ParsePlanError {}

impl FromStr for Plan {
    type Err = ParsePlanError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "free" => Ok(Self::Free),
            "pro" => Ok(Self::Pro),
            "business" => Ok(Self::Business),
            other => Err(ParsePlanError(other.to_owned())),
        }
    }
}

/// The quotas of a plan, in the JSON of a tenant, so the panel never hard-codes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanLimits {
    /// Monitors that are not heartbeats.
    pub monitors: i64,
    /// Heartbeat monitors.
    pub heartbeats: i64,
    /// API keys that are not revoked.
    pub api_keys: i64,
    /// Requests per minute of all the tenant's API keys together.
    pub api_key_requests_per_minute: u64,
    /// Requests per minute of the panel, all members together.
    pub panel_requests_per_minute: u64,
}

/// Status of a tenant's Stripe subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum SubscriptionStatus {
    /// Subscription is active and paid.
    Active,
    /// Subscription is in a trial period.
    Trialing,
    /// Latest renewal payment failed; Stripe is retrying (grace period).
    PastDue,
    /// Subscription has ended or been canceled.
    Canceled,
    /// Initial checkout payment has not settled yet.
    Incomplete,
}

impl SubscriptionStatus {
    /// Lowercase `snake_case` name, as stored and serialized.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Trialing => "trialing",
            Self::PastDue => "past_due",
            Self::Canceled => "canceled",
            Self::Incomplete => "incomplete",
        }
    }
}

impl fmt::Display for SubscriptionStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_serialize_as_their_name() {
        for kind in MonitorKind::ALL {
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(json, format!("\"{kind}\""));
            assert_eq!(serde_json::from_str::<MonitorKind>(&json).unwrap(), kind);
        }
    }

    #[test]
    fn statuses_serialize_as_their_name() {
        let json = serde_json::to_string(&MonitorStatus::Paused).unwrap();
        assert_eq!(json, "\"paused\"");
    }

    #[test]
    fn uptime_needs_checks() {
        assert_eq!(uptime_percent(0, 0), None);
        assert_eq!(uptime_percent(4, 1), Some(75.0));
        assert_eq!(uptime_percent(4, 9), Some(0.0));
    }

    #[test]
    fn only_http_kinds_are_http() {
        assert!(MonitorKind::Http.is_http());
        assert!(MonitorKind::Keyword.is_http());
        assert!(!MonitorKind::Tcp.is_http());
        assert!(!MonitorKind::Heartbeat.is_http());
    }

    #[test]
    fn plans_serialize_parse_and_scale_monotonically() {
        for pair in Plan::ALL.windows(2) {
            let (smaller, larger) = (pair[0].limits(), pair[1].limits());
            assert!(larger.monitors > smaller.monitors, "{pair:?}");
            assert!(larger.heartbeats > smaller.heartbeats, "{pair:?}");
            assert!(larger.api_keys >= smaller.api_keys, "{pair:?}");
            assert!(larger.api_key_requests_per_minute > smaller.api_key_requests_per_minute);
            assert!(larger.panel_requests_per_minute > smaller.panel_requests_per_minute);
            assert!(pair[1].monthly_price_usd_cents() > pair[0].monthly_price_usd_cents());
        }
        for plan in Plan::ALL {
            let json = serde_json::to_string(&plan).unwrap();
            assert_eq!(json, format!("\"{}\"", plan.as_str()));
            assert_eq!(plan.as_str().parse::<Plan>().unwrap(), plan);
            assert_eq!(serde_json::from_str::<Plan>(&json).unwrap(), plan);
        }
        assert!("enterprise".parse::<Plan>().is_err());
        assert_eq!(Plan::Free.limits().monitors, 10);
        assert_eq!(Plan::Free.monthly_price_usd_cents(), 0);
        assert_eq!(Plan::Pro.monthly_price_usd_cents(), 1_900);
        assert_eq!(Plan::Business.monthly_price_usd_cents(), 4_900);
    }

    #[test]
    fn subscription_statuses_serialize_in_snake_case() {
        for (status, expected) in [
            (SubscriptionStatus::Active, "\"active\""),
            (SubscriptionStatus::Trialing, "\"trialing\""),
            (SubscriptionStatus::PastDue, "\"past_due\""),
            (SubscriptionStatus::Canceled, "\"canceled\""),
            (SubscriptionStatus::Incomplete, "\"incomplete\""),
        ] {
            let json = serde_json::to_string(&status).unwrap();
            assert_eq!(json, expected);
            assert_eq!(
                serde_json::from_str::<SubscriptionStatus>(&json).unwrap(),
                status
            );
        }
    }
}
