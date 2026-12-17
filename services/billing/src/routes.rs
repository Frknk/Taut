//! Authenticated `/v1/billing` endpoints for the panel.
//!
//! Any tenant member can read the billing overview (`GET /v1/billing`) to see the active plan,
//! quotas and current usage. Starting Checkout (`POST /v1/billing/checkout`) and opening the
//! Stripe Customer Portal (`POST /v1/billing/portal`) require the `owner` role and a recent
//! authentication (`reauth_required`).

// Axum handlers receive their state by value even when they only borrow it.
#![allow(clippy::needless_pass_by_value)]

use axum::Router;
use axum::extract::State;
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use taut_http::{AppError, Json};
use taut_model::{Plan, PlanLimits, SubscriptionStatus};

use crate::AppState;
use crate::auth::BillingTenant;
use crate::ratelimit::BillingAction;

/// Routes under `/v1/billing`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/billing", get(overview))
        .route("/v1/billing/checkout", post(checkout))
        .route("/v1/billing/portal", post(portal))
}

/// Current resource counts against plan quotas.
#[derive(Debug, Clone, Serialize)]
pub struct BillingUsage {
    /// Active or paused non-heartbeat monitors.
    pub monitors: i64,
    /// Heartbeat monitors.
    pub heartbeats: i64,
    /// Active (non-revoked) API keys.
    pub api_keys: i64,
}

/// Sanitized subscription summary returned to the panel (never leaks Stripe IDs).
#[derive(Debug, Clone, Serialize)]
pub struct BillingSubscription {
    /// Current subscription status.
    pub status: SubscriptionStatus,
    /// Whether the subscription will end at `current_period_end`.
    pub cancel_at_period_end: bool,
    /// End of the current billing period, if known.
    pub current_period_end: Option<DateTime<Utc>>,
    /// Whether a Stripe Customer exists for this tenant (Portal requires `true`).
    pub has_customer: bool,
    /// Whether a Stripe Subscription is currently linked.
    pub has_subscription: bool,
}

/// One plan entry in the billing catalog.
#[derive(Debug, Clone, Serialize)]
pub struct PlanCatalogEntry {
    /// Plan identifier.
    pub plan: Plan,
    /// Reference monthly price in USD cents.
    pub monthly_price_usd_cents: u32,
    /// Quotas enforced for this plan.
    pub limits: PlanLimits,
    /// Whether Checkout can be started for this plan right now.
    pub checkout_available: bool,
}

/// Complete billing overview for a tenant (`GET /v1/billing`).
#[derive(Debug, Clone, Serialize)]
pub struct BillingOverview {
    /// Whether Stripe credentials are configured.
    pub billing_enabled: bool,
    /// Whether Stripe Test Mode is active.
    pub test_mode: bool,
    /// Active plan of the tenant.
    pub plan: Plan,
    /// Quotas of the active plan.
    pub limits: PlanLimits,
    /// Current resource usage.
    pub usage: BillingUsage,
    /// Subscription details, when the tenant has interacted with Stripe.
    pub subscription: Option<BillingSubscription>,
    /// Available commercial plans.
    pub plans: Vec<PlanCatalogEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckoutInput {
    plan: Plan,
}

/// Redirect URL returned by `POST /v1/billing/checkout` and `POST /v1/billing/portal`.
#[derive(Debug, Clone, Serialize)]
pub struct BillingRedirect {
    /// Hosted Stripe URL to redirect the owner's browser to.
    pub url: String,
}

async fn overview(
    State(state): State<AppState>,
    tenant: BillingTenant,
) -> Result<Json<BillingOverview>, AppError> {
    let mut tx = state.tenant_tx(tenant.tenant_id).await?;
    let monitor_counts = sqlx::query!(
        r#"
        SELECT count(*) FILTER (WHERE kind <> 'heartbeat') AS "monitors!",
               count(*) FILTER (WHERE kind = 'heartbeat') AS "heartbeats!"
        FROM monitors
        WHERE tenant_id = $1
        "#,
        tenant.tenant_id,
    )
    .fetch_one(&mut *tx)
    .await?;

    let api_keys = sqlx::query_scalar!(
        r#"
        SELECT count(*) AS "count!"
        FROM api_keys
        WHERE tenant_id = $1 AND revoked_at IS NULL
        "#,
        tenant.tenant_id,
    )
    .fetch_one(&mut *tx)
    .await?;

    let sub = sqlx::query!(
        r#"
        SELECT stripe_customer_id,
               stripe_subscription_id,
               status AS "status: SubscriptionStatus",
               cancel_at_period_end,
               current_period_end
        FROM tenant_subscriptions
        WHERE tenant_id = $1
        "#,
        tenant.tenant_id,
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;

    let billing_enabled = state.stripe.is_configured();
    let plans = Plan::ALL
        .into_iter()
        .map(|plan| PlanCatalogEntry {
            plan,
            monthly_price_usd_cents: plan.monthly_price_usd_cents(),
            limits: plan.limits(),
            checkout_available: plan != Plan::Free && billing_enabled,
        })
        .collect();

    Ok(Json(BillingOverview {
        billing_enabled,
        test_mode: state.stripe.is_test_mode(),
        plan: tenant.plan,
        limits: tenant.plan.limits(),
        usage: BillingUsage {
            monitors: monitor_counts.monitors,
            heartbeats: monitor_counts.heartbeats,
            api_keys,
        },
        subscription: sub.map(|row| BillingSubscription {
            status: row.status,
            cancel_at_period_end: row.cancel_at_period_end,
            current_period_end: row.current_period_end,
            has_customer: row.stripe_customer_id.is_some(),
            has_subscription: row.stripe_subscription_id.is_some(),
        }),
        plans,
    }))
}

async fn checkout(
    State(state): State<AppState>,
    tenant: BillingTenant,
    Json(input): Json<CheckoutInput>,
) -> Result<Json<BillingRedirect>, AppError> {
    tenant.require_owner()?;
    tenant.require_recent_auth()?;

    if !state.stripe.is_configured() {
        return Err(AppError::Unavailable(
            "billing is not configured".to_owned(),
        ));
    }
    if input.plan == Plan::Free {
        return Err(AppError::BadRequest(
            "use the billing portal to cancel your subscription".to_owned(),
        ));
    }
    state
        .limiter
        .hit(
            tenant.tenant_id,
            BillingAction::Checkout,
            state.settings.billing.rate_limit_per_minute,
        )
        .await?;
    let max_paid = state.settings.billing.max_paid_tenants;
    if max_paid > 0 {
        ensure_paid_capacity(&state, tenant.tenant_id, max_paid).await?;
    }
    let price_id = state
        .stripe
        .price_id_for(input.plan)
        .ok_or_else(|| AppError::BadRequest("plan is not available for checkout".to_owned()))?;

    let customer_id = ensure_stripe_customer(&state, &tenant).await?;

    let base = state.settings.app.panel_url.trim_end_matches('/');
    let success_url = format!("{base}/settings/billing?checkout=success");
    let cancel_url = format!("{base}/settings/billing?checkout=canceled");
    let url = state
        .stripe
        .create_checkout_session(
            &customer_id,
            price_id,
            tenant.tenant_id,
            input.plan,
            &success_url,
            &cancel_url,
        )
        .await?;

    metrics::counter!("billing_checkout_sessions_total", "plan" => input.plan.as_str())
        .increment(1);
    tracing::info!(
        plan = input.plan.as_str(),
        "stripe checkout session created"
    );
    Ok(Json(BillingRedirect { url }))
}

async fn ensure_paid_capacity(
    state: &AppState,
    tenant_id: uuid::Uuid,
    max_paid: u64,
) -> Result<(), AppError> {
    let mut sys_tx = state.system_tx().await?;
    let paid_count = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM tenants WHERE plan <> 'free' AND id <> $1"#,
        tenant_id,
    )
    .fetch_one(&mut *sys_tx)
    .await?;
    sys_tx.commit().await?;
    if u64::try_from(paid_count).unwrap_or(0) >= max_paid {
        metrics::counter!("billing_paid_tenant_cap_rejected_total").increment(1);
        return Err(AppError::Denied {
            code: "paid_plan_limit_reached",
            message: "maximum number of paid organizations reached for this environment".to_owned(),
        });
    }
    Ok(())
}

async fn ensure_stripe_customer(
    state: &AppState,
    tenant: &BillingTenant,
) -> Result<String, AppError> {
    let mut tx = state.tenant_tx(tenant.tenant_id).await?;
    sqlx::query!(
        "SELECT id FROM tenants WHERE id = $1 FOR UPDATE",
        tenant.tenant_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let existing = sqlx::query!(
        r#"
        SELECT stripe_customer_id,
               stripe_subscription_id,
               status AS "status: SubscriptionStatus"
        FROM tenant_subscriptions
        WHERE tenant_id = $1
        "#,
        tenant.tenant_id,
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;

    if let Some(sub) = &existing
        && sub.stripe_subscription_id.is_some()
        && matches!(
            sub.status,
            SubscriptionStatus::Active | SubscriptionStatus::Trialing | SubscriptionStatus::PastDue
        )
    {
        return Err(AppError::Conflict(
            "an active subscription already exists; manage it in the billing portal".to_owned(),
        ));
    }

    if let Some(id) = existing.and_then(|row| row.stripe_customer_id) {
        return Ok(id);
    }

    let id = state
        .stripe
        .create_customer(
            tenant.tenant_id,
            &tenant.tenant_slug,
            &tenant.tenant_name,
            &tenant.user_email,
        )
        .await?;
    let mut tx = state.tenant_tx(tenant.tenant_id).await?;
    sqlx::query!(
        r#"
        INSERT INTO tenant_subscriptions (tenant_id, stripe_customer_id, status)
        VALUES ($1, $2, 'incomplete')
        ON CONFLICT (tenant_id) DO UPDATE
        SET stripe_customer_id = COALESCE(tenant_subscriptions.stripe_customer_id, EXCLUDED.stripe_customer_id),
            updated_at = now()
        "#,
        tenant.tenant_id,
        id,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

async fn portal(
    State(state): State<AppState>,
    tenant: BillingTenant,
) -> Result<Json<BillingRedirect>, AppError> {
    tenant.require_owner()?;
    tenant.require_recent_auth()?;

    if !state.stripe.is_configured() {
        return Err(AppError::Unavailable(
            "billing is not configured".to_owned(),
        ));
    }
    state
        .limiter
        .hit(
            tenant.tenant_id,
            BillingAction::Portal,
            state.settings.billing.rate_limit_per_minute,
        )
        .await?;

    let mut tx = state.tenant_tx(tenant.tenant_id).await?;
    let customer_id = sqlx::query_scalar!(
        "SELECT stripe_customer_id FROM tenant_subscriptions WHERE tenant_id = $1",
        tenant.tenant_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .flatten();
    tx.commit().await?;

    let customer_id = customer_id
        .ok_or_else(|| AppError::BadRequest("this tenant has no billing account yet".to_owned()))?;

    let base = state.settings.app.panel_url.trim_end_matches('/');
    let return_url = format!("{base}/settings/billing?portal=return");
    let url = state
        .stripe
        .create_portal_session(&customer_id, &return_url)
        .await?;

    metrics::counter!("billing_portal_sessions_total").increment(1);
    tracing::info!("stripe billing portal session created");
    Ok(Json(BillingRedirect { url }))
}
