//! Taut billing: Stripe Test Mode checkout, customer portal and signed webhooks.
//!
//! Built as an independent service (`taut-billing`, port `8087`). When Stripe credentials are
//! not configured, it runs in fallback mode: `GET /v1/billing` still reports plan quotas and
//! current usage, while Checkout, Customer Portal and Webhooks answer `503`.

pub mod auth;
pub mod ratelimit;
pub mod routes;
pub mod stripe;
pub mod webhooks;

use std::sync::Arc;

use axum::Router;
use metrics_exporter_prometheus::PrometheusHandle;
use sqlx::{PgPool, Postgres, Transaction};
use taut_bus::Bus;
use taut_config::Settings;
use taut_http::{AppError, Probe, ServiceInfo, health, layers, metrics};
use taut_identity::Verifier;
use uuid::Uuid;

use crate::ratelimit::BillingLimiter;
use crate::stripe::StripeClient;

/// Name reported in logs, metrics and `/health`.
pub const SERVICE_NAME: &str = "taut-billing";

/// State shared by the billing handlers.
#[derive(Clone)]
pub struct AppState {
    /// Loaded configuration.
    pub settings: Arc<Settings>,
    /// PostgreSQL pool restricted to `taut_app`.
    pub pool: PgPool,
    /// NATS JetStream bus.
    pub bus: Bus,
    /// Verifies JWT access tokens signed by `taut-auth`.
    pub verifier: Arc<Verifier>,
    /// Stripe Test Mode HTTP client (or disabled fallback).
    pub stripe: StripeClient,
    /// Per-tenant rate limiter for Checkout and Portal sessions.
    pub limiter: BillingLimiter,
}

impl AppState {
    /// Transaction scoped to `tenant_id` with Row-Level Security active.
    pub async fn tenant_tx(
        &self,
        tenant_id: Uuid,
    ) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        taut_db::begin_tenant(&self.pool, tenant_id).await
    }

    /// Transaction with owner rights, bypassing RLS (for incoming Stripe webhooks).
    pub async fn system_tx(&self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        taut_db::begin_system(&self.pool).await
    }
}

/// Builds the complete billing router: `/health`, `/ready`, `/metrics`, `/v1/billing*`, and
/// `/v1/webhooks/stripe`.
pub fn app(
    settings: Arc<Settings>,
    owner: &PgPool,
    bus: Bus,
    verifier: Arc<Verifier>,
    stripe: StripeClient,
    limiter: BillingLimiter,
    metrics_handle: PrometheusHandle,
) -> Router {
    let info = ServiceInfo::new(SERVICE_NAME, env!("CARGO_PKG_VERSION"), &settings.app);
    let http_settings = settings.http.clone();
    let jwks_probe = Probe::new("jwks", {
        let verifier = Arc::clone(&verifier);
        move || {
            let verifier = Arc::clone(&verifier);
            async move {
                if verifier.key_count() == 0 {
                    let _ = verifier.refresh().await;
                }
                verifier.key_count() > 0
            }
        }
    });
    let pool = taut_db::restricted(owner);
    let state = AppState {
        settings,
        pool: pool.clone(),
        bus,
        verifier,
        stripe,
        limiter,
    };

    let v1 = Router::new()
        .merge(routes::router())
        .merge(webhooks::router())
        .with_state(state);

    let router = Router::new()
        .merge(health::router(
            info,
            vec![Probe::database(pool), jwks_probe],
        ))
        .merge(metrics::router(metrics_handle))
        .merge(v1)
        .fallback(not_found);

    layers::apply(router, &http_settings)
}

#[allow(clippy::unused_async)] // axum handlers must be async
async fn not_found() -> AppError {
    AppError::NotFound("route not found".to_owned())
}
