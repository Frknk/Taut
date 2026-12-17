//! `POST /v1/webhooks/stripe`: signed webhook receiver for Stripe Test Mode events.
//!
//! Signature verification runs first over the exact request bytes; `livemode: true` events are
//! rejected (`400`). Deduplication uses `stripe_webhook_events` inside `system_tx()`, then
//! updates `tenant_subscriptions` + `tenants.plan` and queues [`AccountEmail`] notifications to
//! publish over NATS once the database transaction commits.

// Axum handlers receive their state by value even when they only borrow it.
#![allow(clippy::needless_pass_by_value)]

use std::collections::HashMap;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::post;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use taut_http::{AppError, Json, current_trace_id};
use taut_model::events::AccountEmail;
use taut_model::{Plan, SubscriptionStatus};
use uuid::Uuid;

use crate::AppState;

const STRIPE_SIGNATURE_HEADER: &str = "stripe-signature";

/// Routes for Stripe webhooks.
pub fn router() -> Router<AppState> {
    Router::new().route("/v1/webhooks/stripe", post(receive))
}

/// Acknowledgement returned to Stripe.
#[derive(Debug, Serialize)]
pub struct WebhookAck {
    /// Always `true` on `200 OK`.
    pub received: bool,
    /// `true` when `event.id` was already recorded earlier.
    pub duplicate: bool,
}

#[derive(Debug, Deserialize)]
struct StripeEvent {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    livemode: bool,
    data: StripeEventData,
}

#[derive(Debug, Deserialize)]
struct StripeEventData {
    object: Value,
}

struct PendingEmail {
    dedup_id: String,
    email: AccountEmail,
}

enum Outcome {
    Processed,
    Ignored,
}

impl Outcome {
    const fn as_str(&self) -> &'static str {
        match self {
            Self::Processed => "processed",
            Self::Ignored => "ignored",
        }
    }
}

async fn receive(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<WebhookAck>, AppError> {
    let signature = headers
        .get(STRIPE_SIGNATURE_HEADER)
        .and_then(|value| value.to_str().ok());
    state
        .stripe
        .verify_webhook(signature, &body, Utc::now().timestamp())?;

    let event: StripeEvent = serde_json::from_slice(&body)
        .map_err(|err| AppError::BadRequest(format!("invalid stripe event payload: {err}")))?;
    if event.id.trim().is_empty() || event.kind.trim().is_empty() {
        return Err(AppError::BadRequest(
            "stripe event must include id and type".to_owned(),
        ));
    }
    if event.livemode {
        return Err(AppError::BadRequest(
            "live mode stripe events are not accepted".to_owned(),
        ));
    }

    let trace_id = current_trace_id().unwrap_or_else(|| "-".to_owned());
    let mut tx = state.system_tx().await?;
    let inserted = sqlx::query_scalar!(
        r#"
        INSERT INTO stripe_webhook_events (event_id, event_type)
        VALUES ($1, $2)
        ON CONFLICT (event_id) DO NOTHING
        RETURNING event_id
        "#,
        event.id,
        event.kind,
    )
    .fetch_optional(&mut *tx)
    .await?;

    if inserted.is_none() {
        tx.commit().await?;
        metrics::counter!("billing_webhooks_total", "event_type" => event.kind, "result" => "duplicate")
            .increment(1);
        return Ok(Json(WebhookAck {
            received: true,
            duplicate: true,
        }));
    }

    let mut emails = Vec::new();
    let outcome = dispatch(&state, &mut tx, &event, &trace_id, &mut emails).await?;
    tx.commit().await?;

    for item in emails {
        let subject = item.email.subject();
        if let Err(err) = state
            .bus
            .publish_once(subject, &trace_id, &item.dedup_id, &item.email)
            .await
        {
            tracing::warn!(
                event_id = %event.id,
                subject,
                error = %err,
                "could not publish billing notification"
            );
        }
    }

    let result_label = outcome.as_str();
    metrics::counter!(
        "billing_webhooks_total",
        "event_type" => event.kind.clone(),
        "result" => result_label
    )
    .increment(1);
    tracing::info!(
        event_id = %event.id,
        event_type = %event.kind,
        result = result_label,
        "stripe webhook handled"
    );

    Ok(Json(WebhookAck {
        received: true,
        duplicate: false,
    }))
}

async fn dispatch(
    state: &AppState,
    tx: &mut Transaction<'static, Postgres>,
    event: &StripeEvent,
    trace_id: &str,
    emails: &mut Vec<PendingEmail>,
) -> Result<Outcome, AppError> {
    let obj = &event.data.object;
    match event.kind.as_str() {
        "checkout.session.completed" => {
            handle_checkout_completed(state, tx, event, obj, trace_id, emails).await
        }
        "customer.subscription.created" | "customer.subscription.updated" => {
            handle_subscription_changed(state, tx, event, obj, trace_id, emails).await
        }
        "customer.subscription.deleted" => {
            handle_subscription_deleted(state, tx, event, obj, trace_id, emails).await
        }
        "invoice.payment_failed" => {
            handle_payment_failed(state, tx, event, obj, trace_id, emails).await
        }
        _ => Ok(Outcome::Ignored),
    }
}

async fn handle_checkout_completed(
    state: &AppState,
    tx: &mut Transaction<'static, Postgres>,
    event: &StripeEvent,
    obj: &Value,
    trace_id: &str,
    emails: &mut Vec<PendingEmail>,
) -> Result<Outcome, AppError> {
    let tenant_id = metadata_uuid(obj, "tenant_id")
        .or_else(|| string_field(obj, "client_reference_id").and_then(|s| Uuid::parse_str(s).ok()));
    let Some(tenant_id) = tenant_id else {
        tracing::warn!(event_id = %event.id, "checkout.session.completed without tenant_id");
        return Ok(Outcome::Ignored);
    };
    let Some(plan) = metadata_plan(obj) else {
        tracing::warn!(event_id = %event.id, %tenant_id, "checkout.session.completed without valid plan");
        return Ok(Outcome::Ignored);
    };
    let Some((tenant_name, old_plan)) = lock_tenant(&mut *tx, tenant_id).await? else {
        tracing::warn!(event_id = %event.id, %tenant_id, "ignoring webhook for deleted tenant");
        return Ok(Outcome::Ignored);
    };

    let customer_id = stripe_id(obj.get("customer"));
    let subscription_id = stripe_id(obj.get("subscription"));
    let price_id = state.stripe.price_id_for(plan);

    sqlx::query!(
        r#"
        INSERT INTO tenant_subscriptions (
            tenant_id, stripe_customer_id, stripe_subscription_id, stripe_price_id,
            status, cancel_at_period_end, updated_at
        )
        VALUES ($1, $2, $3, $4, 'active', false, now())
        ON CONFLICT (tenant_id) DO UPDATE
        SET stripe_customer_id = COALESCE(EXCLUDED.stripe_customer_id, tenant_subscriptions.stripe_customer_id),
            stripe_subscription_id = COALESCE(EXCLUDED.stripe_subscription_id, tenant_subscriptions.stripe_subscription_id),
            stripe_price_id = COALESCE(EXCLUDED.stripe_price_id, tenant_subscriptions.stripe_price_id),
            status = 'active',
            cancel_at_period_end = false,
            updated_at = now()
        "#,
        tenant_id,
        customer_id,
        subscription_id,
        price_id,
    )
    .execute(&mut **tx)
    .await?;

    sqlx::query!(
        "UPDATE tenants SET plan = $2 WHERE id = $1",
        tenant_id,
        plan.as_str(),
    )
    .execute(&mut **tx)
    .await?;

    if old_plan != plan {
        queue_plan_changed(
            state,
            &mut *tx,
            &event.id,
            trace_id,
            tenant_id,
            &tenant_name,
            plan,
            None,
            emails,
        )
        .await?;
    }
    Ok(Outcome::Processed)
}

async fn handle_subscription_changed(
    state: &AppState,
    tx: &mut Transaction<'static, Postgres>,
    event: &StripeEvent,
    obj: &Value,
    trace_id: &str,
    emails: &mut Vec<PendingEmail>,
) -> Result<Outcome, AppError> {
    let customer_id = stripe_id(obj.get("customer"));
    let subscription_id = string_field(obj, "id");
    let Some(tenant_id) = resolve_tenant_id(
        &mut *tx,
        metadata_uuid(obj, "tenant_id"),
        subscription_id,
        customer_id.as_deref(),
    )
    .await?
    else {
        tracing::warn!(event_id = %event.id, "subscription event could not be matched to a tenant");
        return Ok(Outcome::Ignored);
    };

    let Some((tenant_name, old_plan)) = lock_tenant(&mut *tx, tenant_id).await? else {
        tracing::warn!(event_id = %event.id, %tenant_id, "ignoring webhook for deleted tenant");
        return Ok(Outcome::Ignored);
    };

    let price_id = subscription_price_id(obj);
    let mapped_plan = price_id
        .and_then(|id| state.stripe.plan_for_price_id(id))
        .or_else(|| metadata_plan(obj));
    let Some(mapped_plan) = mapped_plan else {
        tracing::warn!(event_id = %event.id, %tenant_id, ?price_id, "subscription price does not map to a plan");
        return Ok(Outcome::Ignored);
    };

    let status = map_stripe_status(string_field(obj, "status").unwrap_or("active"));
    let cancel_at_period_end = obj
        .get("cancel_at_period_end")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let current_period_end = subscription_period_end(obj);

    // Grace period on `past_due`: keep the paid plan until Stripe cancels the subscription.
    let effective_plan = if status == SubscriptionStatus::Canceled {
        Plan::Free
    } else {
        mapped_plan
    };

    sqlx::query!(
        r#"
        INSERT INTO tenant_subscriptions (
            tenant_id, stripe_customer_id, stripe_subscription_id, stripe_price_id,
            status, cancel_at_period_end, current_period_end, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, now())
        ON CONFLICT (tenant_id) DO UPDATE
        SET stripe_customer_id = COALESCE(EXCLUDED.stripe_customer_id, tenant_subscriptions.stripe_customer_id),
            stripe_subscription_id = COALESCE(EXCLUDED.stripe_subscription_id, tenant_subscriptions.stripe_subscription_id),
            stripe_price_id = COALESCE(EXCLUDED.stripe_price_id, tenant_subscriptions.stripe_price_id),
            status = EXCLUDED.status,
            cancel_at_period_end = EXCLUDED.cancel_at_period_end,
            current_period_end = COALESCE(EXCLUDED.current_period_end, tenant_subscriptions.current_period_end),
            updated_at = now()
        "#,
        tenant_id,
        customer_id,
        subscription_id,
        price_id,
        status.as_str(),
        cancel_at_period_end,
        current_period_end,
    )
    .execute(&mut **tx)
    .await?;

    sqlx::query!(
        "UPDATE tenants SET plan = $2 WHERE id = $1",
        tenant_id,
        effective_plan.as_str(),
    )
    .execute(&mut **tx)
    .await?;

    if old_plan != effective_plan {
        queue_plan_changed(
            state,
            &mut *tx,
            &event.id,
            trace_id,
            tenant_id,
            &tenant_name,
            effective_plan,
            current_period_end,
            emails,
        )
        .await?;
    }
    Ok(Outcome::Processed)
}

async fn handle_subscription_deleted(
    state: &AppState,
    tx: &mut Transaction<'static, Postgres>,
    event: &StripeEvent,
    obj: &Value,
    trace_id: &str,
    emails: &mut Vec<PendingEmail>,
) -> Result<Outcome, AppError> {
    let customer_id = stripe_id(obj.get("customer"));
    let subscription_id = string_field(obj, "id");
    let Some(tenant_id) = resolve_tenant_id(
        &mut *tx,
        metadata_uuid(obj, "tenant_id"),
        subscription_id,
        customer_id.as_deref(),
    )
    .await?
    else {
        tracing::warn!(event_id = %event.id, "subscription.deleted could not be matched to a tenant");
        return Ok(Outcome::Ignored);
    };

    let Some((tenant_name, old_plan)) = lock_tenant(&mut *tx, tenant_id).await? else {
        tracing::warn!(event_id = %event.id, %tenant_id, "ignoring webhook for deleted tenant");
        return Ok(Outcome::Ignored);
    };

    sqlx::query!(
        r#"
        UPDATE tenant_subscriptions
        SET status = 'canceled',
            cancel_at_period_end = false,
            stripe_subscription_id = NULL,
            stripe_price_id = NULL,
            updated_at = now()
        WHERE tenant_id = $1
        "#,
        tenant_id,
    )
    .execute(&mut **tx)
    .await?;

    sqlx::query!("UPDATE tenants SET plan = 'free' WHERE id = $1", tenant_id)
        .execute(&mut **tx)
        .await?;

    if old_plan != Plan::Free {
        queue_plan_changed(
            state,
            &mut *tx,
            &event.id,
            trace_id,
            tenant_id,
            &tenant_name,
            Plan::Free,
            None,
            emails,
        )
        .await?;
    }
    Ok(Outcome::Processed)
}

async fn handle_payment_failed(
    state: &AppState,
    tx: &mut Transaction<'static, Postgres>,
    event: &StripeEvent,
    obj: &Value,
    trace_id: &str,
    emails: &mut Vec<PendingEmail>,
) -> Result<Outcome, AppError> {
    let customer_id = stripe_id(obj.get("customer"));
    let subscription_id = stripe_id(obj.get("subscription"));
    let Some(tenant_id) = resolve_tenant_id(
        &mut *tx,
        None,
        subscription_id.as_deref(),
        customer_id.as_deref(),
    )
    .await?
    else {
        tracing::warn!(event_id = %event.id, "invoice.payment_failed could not be matched to a tenant");
        return Ok(Outcome::Ignored);
    };

    let Some((tenant_name, current_plan)) = lock_tenant(&mut *tx, tenant_id).await? else {
        tracing::warn!(event_id = %event.id, %tenant_id, "ignoring webhook for deleted tenant");
        return Ok(Outcome::Ignored);
    };

    sqlx::query!(
        r#"
        UPDATE tenant_subscriptions
        SET status = 'past_due', updated_at = now()
        WHERE tenant_id = $1
        "#,
        tenant_id,
    )
    .execute(&mut **tx)
    .await?;

    let billing_link = billing_link(state);
    let test_mode = state.stripe.is_test_mode();
    for (owner_id, email) in tenant_owners(&mut *tx, tenant_id).await? {
        emails.push(PendingEmail {
            dedup_id: format!("{}:{owner_id}", event.id),
            email: AccountEmail::BillingPaymentFailed {
                trace_id: trace_id.to_owned(),
                to: email,
                tenant_id,
                tenant_name: tenant_name.clone(),
                plan: current_plan,
                billing_link: billing_link.clone(),
                test_mode,
            },
        });
    }
    Ok(Outcome::Processed)
}

#[allow(clippy::too_many_arguments)]
async fn queue_plan_changed(
    state: &AppState,
    conn: &mut PgConnection,
    event_id: &str,
    trace_id: &str,
    tenant_id: Uuid,
    tenant_name: &str,
    plan: Plan,
    current_period_end: Option<DateTime<Utc>>,
    emails: &mut Vec<PendingEmail>,
) -> Result<(), AppError> {
    let billing_link = billing_link(state);
    let test_mode = state.stripe.is_test_mode();
    for (owner_id, email) in tenant_owners(conn, tenant_id).await? {
        emails.push(PendingEmail {
            dedup_id: format!("{event_id}:{owner_id}"),
            email: AccountEmail::BillingPlanChanged {
                trace_id: trace_id.to_owned(),
                to: email,
                tenant_id,
                tenant_name: tenant_name.to_owned(),
                plan,
                current_period_end,
                billing_link: billing_link.clone(),
                test_mode,
            },
        });
    }
    Ok(())
}

fn billing_link(state: &AppState) -> String {
    format!(
        "{}/settings/billing",
        state.settings.app.panel_url.trim_end_matches('/')
    )
}

async fn lock_tenant(
    conn: &mut PgConnection,
    tenant_id: Uuid,
) -> Result<Option<(String, Plan)>, AppError> {
    let row = sqlx::query!(
        r#"
        SELECT name, plan AS "plan: Plan"
        FROM tenants
        WHERE id = $1
        FOR UPDATE
        "#,
        tenant_id,
    )
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|r| (r.name, r.plan)))
}

async fn tenant_owners(
    conn: &mut PgConnection,
    tenant_id: Uuid,
) -> Result<Vec<(Uuid, String)>, AppError> {
    let rows = sqlx::query!(
        r#"
        SELECT u.id, u.email
        FROM memberships m
        JOIN users u ON u.id = m.user_id
        WHERE m.tenant_id = $1 AND m.role = 'owner'
        ORDER BY m.created_at
        "#,
        tenant_id,
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|r| (r.id, r.email)).collect())
}

async fn resolve_tenant_id(
    conn: &mut PgConnection,
    from_metadata: Option<Uuid>,
    subscription_id: Option<&str>,
    customer_id: Option<&str>,
) -> Result<Option<Uuid>, AppError> {
    if let Some(id) = from_metadata {
        return Ok(Some(id));
    }
    if let Some(sub_id) = subscription_id {
        let found = sqlx::query_scalar!(
            "SELECT tenant_id FROM tenant_subscriptions WHERE stripe_subscription_id = $1",
            sub_id,
        )
        .fetch_optional(&mut *conn)
        .await?;
        if found.is_some() {
            return Ok(found);
        }
    }
    if let Some(cus_id) = customer_id {
        let found = sqlx::query_scalar!(
            "SELECT tenant_id FROM tenant_subscriptions WHERE stripe_customer_id = $1",
            cus_id,
        )
        .fetch_optional(&mut *conn)
        .await?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

fn metadata_map(obj: &Value) -> HashMap<String, String> {
    obj.get("metadata")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

fn metadata_uuid(obj: &Value, key: &str) -> Option<Uuid> {
    metadata_map(obj)
        .get(key)
        .and_then(|raw| Uuid::parse_str(raw.trim()).ok())
}

fn metadata_plan(obj: &Value) -> Option<Plan> {
    metadata_map(obj)
        .get("plan")
        .and_then(|raw| raw.parse::<Plan>().ok())
}

fn string_field<'a>(obj: &'a Value, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str)
}

fn stripe_id(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(s) = value.as_str() {
        return Some(s.to_owned());
    }
    value
        .get("id")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn subscription_price_id(obj: &Value) -> Option<&str> {
    obj.get("items")
        .and_then(|items| items.get("data"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("price"))
        .and_then(|price| price.get("id"))
        .and_then(Value::as_str)
}

fn subscription_period_end(obj: &Value) -> Option<DateTime<Utc>> {
    let ts = obj
        .get("current_period_end")
        .and_then(Value::as_i64)
        .or_else(|| {
            obj.get("items")
                .and_then(|items| items.get("data"))
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|item| item.get("current_period_end"))
                .and_then(Value::as_i64)
        })?;
    DateTime::from_timestamp(ts, 0)
}

fn map_stripe_status(raw: &str) -> SubscriptionStatus {
    match raw {
        "trialing" => SubscriptionStatus::Trialing,
        "past_due" | "unpaid" => SubscriptionStatus::PastDue,
        "canceled" | "incomplete_expired" => SubscriptionStatus::Canceled,
        "incomplete" => SubscriptionStatus::Incomplete,
        _ => SubscriptionStatus::Active,
    }
}
