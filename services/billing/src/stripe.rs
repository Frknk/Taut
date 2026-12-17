//! Minimal Stripe Test Mode client over HTTP (`reqwest` + form-encoded bodies).
//!
//! Never uses [`taut_net::guarded_client`] so integration tests can point `stripe_api_url` at
//! a local mock server; all live keys (`sk_live_...`) are rejected at startup. Webhook
//! signatures are verified with [`taut_identity::webhook::verify`].

use std::sync::Arc;
use std::time::Duration;

use anyhow::bail;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use taut_config::BillingSettings;
use taut_http::AppError;
use taut_model::Plan;
use uuid::Uuid;

/// Timeout for calls to the Stripe REST API.
const STRIPE_TIMEOUT: Duration = Duration::from_secs(10);

/// Stripe REST API client; cheap to clone. `None` when Stripe is not configured (fallback mode).
#[derive(Clone)]
pub struct StripeClient(Option<Arc<Inner>>);

struct Inner {
    client: reqwest::Client,
    secret_key: String,
    webhook_secret: String,
    price_pro: String,
    price_business: String,
    api_url: String,
}

#[derive(Deserialize)]
struct StripeCustomer {
    id: String,
}

#[derive(Deserialize)]
struct StripeSession {
    url: Option<String>,
}

impl StripeClient {
    /// Builds a client from [`BillingSettings`].
    ///
    /// Empty settings return [`Self::disabled`] (fallback mode). Partial settings or non-test
    /// keys (anything not starting with `sk_test_`) fail fast at startup.
    pub fn from_settings(settings: &BillingSettings) -> anyhow::Result<Self> {
        if !settings.has_any_stripe_setting() {
            return Ok(Self::disabled());
        }
        if !settings.is_configured() {
            bail!(
                "incomplete Stripe billing configuration: set secret key, webhook secret, and both price ids"
            );
        }
        let secret_key = settings.stripe_secret_key.trim().to_owned();
        if !secret_key.starts_with("sk_test_") {
            bail!("TAUT_BILLING__STRIPE_SECRET_KEY must be a Stripe test key (sk_test_...)");
        }
        taut_net::install_crypto_provider();
        let client = reqwest::Client::builder().timeout(STRIPE_TIMEOUT).build()?;
        Ok(Self(Some(Arc::new(Inner {
            client,
            secret_key,
            webhook_secret: settings.stripe_webhook_secret.trim().to_owned(),
            price_pro: settings.stripe_price_pro.trim().to_owned(),
            price_business: settings.stripe_price_business.trim().to_owned(),
            api_url: settings.stripe_api_url.trim_end_matches('/').to_owned(),
        }))))
    }

    /// Fallback client with Stripe disabled: `GET /v1/billing` still reports quotas and usage,
    /// while Checkout, Customer Portal, and Webhooks return `503`.
    #[must_use]
    pub fn disabled() -> Self {
        Self(None)
    }

    /// Whether Stripe credentials and price IDs are configured.
    #[must_use]
    pub fn is_configured(&self) -> bool {
        self.0.is_some()
    }

    /// Whether billing runs in test mode (always `true`, because live keys are rejected).
    #[must_use]
    pub const fn is_test_mode(&self) -> bool {
        let _ = self;
        true
    }

    /// Configured Stripe Price ID for `plan`, if any.
    #[must_use]
    pub fn price_id_for(&self, plan: Plan) -> Option<&str> {
        let inner = self.0.as_ref()?;
        match plan {
            Plan::Free => None,
            Plan::Pro => Some(&inner.price_pro),
            Plan::Business => Some(&inner.price_business),
        }
    }

    /// Maps a Stripe Price ID back to a [`Plan`].
    #[must_use]
    pub fn plan_for_price_id(&self, price_id: &str) -> Option<Plan> {
        let inner = self.0.as_ref()?;
        if price_id == inner.price_pro {
            Some(Plan::Pro)
        } else if price_id == inner.price_business {
            Some(Plan::Business)
        } else {
            None
        }
    }

    /// Verifies a `Stripe-Signature` header over the raw request `body` at `now` (unix seconds).
    pub fn verify_webhook(
        &self,
        signature_header: Option<&str>,
        body: &[u8],
        now: i64,
    ) -> Result<(), AppError> {
        let inner = self.require_inner()?;
        let header = signature_header
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| AppError::BadRequest("missing stripe-signature header".to_owned()))?;
        taut_identity::webhook::verify(&inner.webhook_secret, header, body, now)
            .map_err(|err| AppError::BadRequest(format!("invalid stripe signature: {err}")))
    }

    /// Creates a Stripe customer for the given tenant and returns its `cus_...` ID.
    pub async fn create_customer(
        &self,
        tenant_id: Uuid,
        tenant_slug: &str,
        tenant_name: &str,
        email: &str,
    ) -> Result<String, AppError> {
        let inner = self.require_inner()?;
        let tenant_id_str = tenant_id.to_string();
        let customer: StripeCustomer = post_form(
            inner,
            "/v1/customers",
            &[
                ("email", email),
                ("name", tenant_name),
                ("metadata[tenant_id]", &tenant_id_str),
                ("metadata[tenant_slug]", tenant_slug),
            ],
        )
        .await?;
        Ok(customer.id)
    }

    /// Creates a Stripe Checkout Session for a monthly subscription and returns its redirect URL.
    pub async fn create_checkout_session(
        &self,
        customer_id: &str,
        price_id: &str,
        tenant_id: Uuid,
        plan: Plan,
        success_url: &str,
        cancel_url: &str,
    ) -> Result<String, AppError> {
        let inner = self.require_inner()?;
        let tenant_id_str = tenant_id.to_string();
        let plan_str = plan.as_str();
        let session: StripeSession = post_form(
            inner,
            "/v1/checkout/sessions",
            &[
                ("mode", "subscription"),
                ("customer", customer_id),
                ("line_items[0][price]", price_id),
                ("line_items[0][quantity]", "1"),
                ("client_reference_id", &tenant_id_str),
                ("success_url", success_url),
                ("cancel_url", cancel_url),
                ("metadata[tenant_id]", &tenant_id_str),
                ("metadata[plan]", plan_str),
                ("subscription_data[metadata][tenant_id]", &tenant_id_str),
                ("subscription_data[metadata][plan]", plan_str),
            ],
        )
        .await?;
        session
            .url
            .filter(|url| !url.is_empty())
            .ok_or_else(|| AppError::Unavailable("stripe checkout returned no redirect url".into()))
    }

    /// Creates a Stripe Customer Portal session and returns its redirect URL.
    pub async fn create_portal_session(
        &self,
        customer_id: &str,
        return_url: &str,
    ) -> Result<String, AppError> {
        let inner = self.require_inner()?;
        let session: StripeSession = post_form(
            inner,
            "/v1/billing_portal/sessions",
            &[("customer", customer_id), ("return_url", return_url)],
        )
        .await?;
        session
            .url
            .filter(|url| !url.is_empty())
            .ok_or_else(|| AppError::Unavailable("stripe portal returned no redirect url".into()))
    }

    fn require_inner(&self) -> Result<&Inner, AppError> {
        self.0
            .as_deref()
            .ok_or_else(|| AppError::Unavailable("billing is not configured".to_owned()))
    }
}

fn encode_form(params: &[(&str, &str)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    serializer.extend_pairs(params.iter().copied());
    serializer.finish()
}

async fn post_form<T: DeserializeOwned>(
    inner: &Inner,
    path: &str,
    params: &[(&str, &str)],
) -> Result<T, AppError> {
    let encoded = encode_form(params);

    let url = format!("{}{path}", inner.api_url);
    let response = inner
        .client
        .post(&url)
        .bearer_auth(&inner.secret_key)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(encoded)
        .send()
        .await
        .map_err(|err| {
            tracing::warn!(path, error = %err, "stripe request failed");
            AppError::Unavailable("stripe billing service unavailable".to_owned())
        })?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        tracing::warn!(path, status = status.as_u16(), body = %body, "stripe returned error");
        return Err(AppError::Unavailable(
            "stripe billing service returned an error".to_owned(),
        ));
    }

    response.json::<T>().await.map_err(|err| {
        tracing::warn!(path, error = %err, "failed to decode stripe response");
        AppError::Unavailable("invalid response from stripe".to_owned())
    })
}
