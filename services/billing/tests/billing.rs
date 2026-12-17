//! Integration tests for `taut-billing` (`#[sqlx::test]` + local Axum mock Stripe server).

#![allow(dead_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State as AxumState;
use axum::routing::post;
use axum::{Json as AxumJson, Router};
use chrono::Utc;
use futures::StreamExt;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use taut_billing::ratelimit::BillingLimiter;
use taut_billing::stripe::StripeClient;
use taut_bus::Bus;
use taut_config::{BillingSettings, Settings};
use taut_identity::webhook;
use taut_identity::{Claims, KeyPair, TokenKind, Verifier};
use taut_model::Plan;
use taut_model::events::{AccountEmail, subjects};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

const ISSUER: &str = "taut-auth";
const WEBHOOK_SECRET: &str = "whsec_test_billing_secret";
const PRICE_PRO: &str = "price_pro_test";
const PRICE_BUSINESS: &str = "price_business_test";

#[derive(Default, Clone)]
struct MockStripeState {
    calls: Arc<Mutex<Vec<(String, String)>>>,
    next_customer: Arc<Mutex<u32>>,
    next_session: Arc<Mutex<u32>>,
}

async fn mock_stripe() -> (String, MockStripeState) {
    let state = MockStripeState::default();
    let app = Router::new()
        .route(
            "/v1/customers",
            post(
                |AxumState(st): AxumState<MockStripeState>, body: String| async move {
                    st.calls
                        .lock()
                        .unwrap()
                        .push(("customers".to_owned(), body));
                    let mut n = st.next_customer.lock().unwrap();
                    *n += 1;
                    AxumJson(json!({ "id": format!("cus_mock_{}", *n) }))
                },
            ),
        )
        .route(
            "/v1/checkout/sessions",
            post(
                |AxumState(st): AxumState<MockStripeState>, body: String| async move {
                    st.calls.lock().unwrap().push(("checkout".to_owned(), body));
                    let mut n = st.next_session.lock().unwrap();
                    *n += 1;
                    AxumJson(
                        json!({ "url": format!("https://checkout.stripe.test/session_{}", *n) }),
                    )
                },
            ),
        )
        .route(
            "/v1/billing_portal/sessions",
            post(
                |AxumState(st): AxumState<MockStripeState>, body: String| async move {
                    st.calls.lock().unwrap().push(("portal".to_owned(), body));
                    AxumJson(json!({ "url": "https://billing.stripe.test/portal_1" }))
                },
            ),
        )
        .with_state(state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), state)
}

struct TestApp {
    router: Router,
    keys: KeyPair,
    pool: PgPool,
    bus: Bus,
}

async fn build_app(pool: PgPool, stripe_settings: BillingSettings) -> TestApp {
    build_app_with_limiter(pool, stripe_settings, closed_redis()).await
}

async fn build_app_with_limiter(
    pool: PgPool,
    stripe_settings: BillingSettings,
    limiter: BillingLimiter,
) -> TestApp {
    let settings = Arc::new(Settings {
        billing: stripe_settings,
        ..Settings::default()
    });
    let telemetry = taut_telemetry::init(taut_billing::SERVICE_NAME, &settings.telemetry)
        .expect("telemetry init");
    let bus = Bus::connect(&settings.nats, "billing-tests")
        .await
        .expect("nats is up (just up)");
    let keys = KeyPair::generate();
    let verifier = Arc::new(Verifier::from_jwks(&keys.jwks(), ISSUER));
    let stripe = StripeClient::from_settings(&settings.billing).expect("valid stripe settings");
    let router = taut_billing::app(
        settings,
        &pool,
        bus.clone(),
        verifier,
        stripe,
        limiter,
        telemetry.metrics().clone(),
    );
    TestApp {
        router,
        keys,
        pool,
        bus,
    }
}

fn closed_redis() -> BillingLimiter {
    BillingLimiter::lazy("redis://127.0.0.1:1").expect("lazy redis builds")
}

fn local_redis() -> BillingLimiter {
    let url = Settings::load().expect("settings load").redis.url;
    BillingLimiter::lazy(&url).expect("lazy redis builds")
}

fn configured_stripe(api_url: String) -> BillingSettings {
    BillingSettings {
        stripe_secret_key: "sk_test_mock_key".to_owned(),
        stripe_webhook_secret: WEBHOOK_SECRET.to_owned(),
        stripe_price_pro: PRICE_PRO.to_owned(),
        stripe_price_business: PRICE_BUSINESS.to_owned(),
        stripe_api_url: api_url,
        max_paid_tenants: 0,
        rate_limit_per_minute: 5,
    }
}

fn token_for(keys: &KeyPair, user_id: Uuid, auth_age_secs: i64) -> String {
    let now = Utc::now().timestamp();
    keys.sign(&Claims {
        iss: ISSUER.to_owned(),
        sub: user_id,
        jti: ulid::Ulid::generate().to_string(),
        sid: Uuid::now_v7(),
        iat: now,
        exp: now + 900,
        auth_time: now - auth_age_secs,
        mfa: false,
        ver: 1,
        kind: TokenKind::Access,
    })
    .expect("token signs")
}

async fn seed_tenant(pool: &PgPool, slug: &str, owner_email: &str) -> (Uuid, Uuid) {
    let tenant_id = Uuid::now_v7();
    let user_id = Uuid::now_v7();
    sqlx::query("INSERT INTO tenants (id, slug, name) VALUES ($1, $2, $3)")
        .bind(tenant_id)
        .bind(slug)
        .bind(format!("Org {slug}"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO users (id, email, name, password_hash, email_verified_at)
         VALUES ($1, $2, 'Owner', 'unused', now())",
    )
    .bind(user_id)
    .bind(owner_email)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO memberships (user_id, tenant_id, role) VALUES ($1, $2, 'owner')")
        .bind(user_id)
        .bind(tenant_id)
        .execute(pool)
        .await
        .unwrap();
    (tenant_id, user_id)
}

async fn add_member(pool: &PgPool, tenant_id: Uuid, email: &str) -> Uuid {
    let user_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO users (id, email, name, password_hash, email_verified_at)
         VALUES ($1, $2, 'Member', 'unused', now())",
    )
    .bind(user_id)
    .bind(email)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO memberships (user_id, tenant_id, role) VALUES ($1, $2, 'member')")
        .bind(user_id)
        .bind(tenant_id)
        .execute(pool)
        .await
        .unwrap();
    user_id
}

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    token: Option<&str>,
    tenant: Option<Uuid>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    if let Some(tenant) = tenant {
        builder = builder.header("x-tenant-id", tenant.to_string());
    }
    let request = match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string())),
        None => builder.body(axum::body::Body::empty()),
    }
    .unwrap();

    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, json)
}

async fn send_webhook(
    router: &Router,
    payload: &Value,
    signature: Option<&str>,
) -> (StatusCode, Value) {
    let raw = serde_json::to_vec(payload).unwrap();
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri("/v1/webhooks/stripe")
        .header("content-type", "application/json");
    if let Some(sig) = signature {
        builder = builder.header("stripe-signature", sig);
    }
    let request = builder.body(axum::body::Body::from(raw)).unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, json)
}

fn sign_payload(payload: &Value, timestamp: i64) -> String {
    let raw = serde_json::to_vec(payload).unwrap();
    webhook::sign(WEBHOOK_SECRET, timestamp, &raw)
}

#[test]
fn stripe_client_rejects_live_and_incomplete_keys() {
    let live = BillingSettings {
        stripe_secret_key: "sk_live_not_allowed".to_owned(),
        stripe_webhook_secret: WEBHOOK_SECRET.to_owned(),
        stripe_price_pro: PRICE_PRO.to_owned(),
        stripe_price_business: PRICE_BUSINESS.to_owned(),
        stripe_api_url: "https://api.stripe.com".to_owned(),
        max_paid_tenants: 0,
        rate_limit_per_minute: 5,
    };
    assert!(StripeClient::from_settings(&live).is_err());

    let partial = BillingSettings {
        stripe_secret_key: "sk_test_only".to_owned(),
        ..Settings::default().billing
    };
    assert!(StripeClient::from_settings(&partial).is_err());

    let empty = Settings::default().billing;
    let disabled = StripeClient::from_settings(&empty).unwrap();
    assert!(!disabled.is_configured());
    assert!(disabled.is_test_mode());
}

#[sqlx::test(migrator = "taut_db::MIGRATOR")]
async fn fallback_mode_reports_usage_and_rejects_mutations(pool: PgPool) {
    let app = build_app(pool.clone(), Settings::default().billing).await;
    let (tenant_id, owner_id) = seed_tenant(&pool, "fallback-org", "fb@test.taut").await;

    // Seed 2 HTTP monitors, 1 heartbeat, 1 active API key and 1 revoked API key.
    for (idx, kind, target) in [
        (1, "http", Some("https://example.com")),
        (2, "tcp", Some("example.com:443")),
    ] {
        sqlx::query(
            "INSERT INTO monitors (id, tenant_id, name, kind, target) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(tenant_id)
        .bind(format!("Mon {idx}"))
        .bind(kind)
        .bind(target)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO monitors (id, tenant_id, name, kind, heartbeat_token)
         VALUES ($1, $2, 'HB', 'heartbeat', 'hb_tok_1')",
    )
    .bind(Uuid::now_v7())
    .bind(tenant_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO api_keys (id, tenant_id, name, prefix, key_hash, scope)
         VALUES ($1, $2, 'Active', 'taut_live_a', 'hash_active', 'read')",
    )
    .bind(Uuid::now_v7())
    .bind(tenant_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO api_keys (id, tenant_id, name, prefix, key_hash, scope, revoked_at)
         VALUES ($1, $2, 'Revoked', 'taut_live_r', 'hash_revoked', 'read', now())",
    )
    .bind(Uuid::now_v7())
    .bind(tenant_id)
    .execute(&pool)
    .await
    .unwrap();

    let token = token_for(&app.keys, owner_id, 0);
    let (status, body) = send(
        &app.router,
        Method::GET,
        "/v1/billing",
        Some(&token),
        Some(tenant_id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["billing_enabled"], false);
    assert_eq!(body["test_mode"], true);
    assert_eq!(body["plan"], "free");
    assert_eq!(body["usage"]["monitors"], 2);
    assert_eq!(body["usage"]["heartbeats"], 1);
    assert_eq!(body["usage"]["api_keys"], 1);
    assert_eq!(body["plans"].as_array().unwrap().len(), 3);

    let (status, _) = send(
        &app.router,
        Method::POST,
        "/v1/billing/checkout",
        Some(&token),
        Some(tenant_id),
        Some(json!({ "plan": "pro" })),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    let (status, _) = send(
        &app.router,
        Method::POST,
        "/v1/billing/portal",
        Some(&token),
        Some(tenant_id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[sqlx::test(migrator = "taut_db::MIGRATOR")]
async fn enforces_api_key_rejection_owner_role_and_recent_auth(pool: PgPool) {
    let (stripe_url, _) = mock_stripe().await;
    let app = build_app(pool.clone(), configured_stripe(stripe_url)).await;
    let (tenant_id, owner_id) = seed_tenant(&pool, "auth-org", "own@test.taut").await;
    let member_id = add_member(&pool, tenant_id, "mem@test.taut").await;

    // API keys are rejected with 401.
    let (status, _) = send(
        &app.router,
        Method::GET,
        "/v1/billing",
        Some("taut_live_fake_key"),
        Some(tenant_id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Members can read GET /v1/billing, but cannot start checkout or portal.
    let member_token = token_for(&app.keys, member_id, 0);
    let (status, _) = send(
        &app.router,
        Method::GET,
        "/v1/billing",
        Some(&member_token),
        Some(tenant_id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for path in ["/v1/billing/checkout", "/v1/billing/portal"] {
        let body = if path.ends_with("checkout") {
            Some(json!({ "plan": "pro" }))
        } else {
            None
        };
        let (status, _) = send(
            &app.router,
            Method::POST,
            path,
            Some(&member_token),
            Some(tenant_id),
            body,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }

    // Stale owner session requires step-up reauth.
    let stale_token = token_for(&app.keys, owner_id, 305);
    let (status, body) = send(
        &app.router,
        Method::POST,
        "/v1/billing/checkout",
        Some(&stale_token),
        Some(tenant_id),
        Some(json!({ "plan": "pro" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "reauth_required");

    let (status, body) = send(
        &app.router,
        Method::POST,
        "/v1/billing/portal",
        Some(&stale_token),
        Some(tenant_id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "reauth_required");
}

#[sqlx::test(migrator = "taut_db::MIGRATOR")]
async fn checkout_portal_and_signed_webhooks_drive_full_subscription_lifecycle(pool: PgPool) {
    let (stripe_url, mock) = mock_stripe().await;
    let app = build_app(pool.clone(), configured_stripe(stripe_url)).await;
    let (tenant_id, owner_id) = seed_tenant(&pool, "acme-bill", "ceo@acme.test").await;
    let token = token_for(&app.keys, owner_id, 0);

    let mut sub = app
        .bus
        .client()
        .subscribe(subjects::TENANTS_ALL)
        .await
        .expect("subscribe");

    // Portal before having a customer returns 400.
    let (status, _) = send(
        &app.router,
        Method::POST,
        "/v1/billing/portal",
        Some(&token),
        Some(tenant_id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Checkout for `free` returns 400.
    let (status, _) = send(
        &app.router,
        Method::POST,
        "/v1/billing/checkout",
        Some(&token),
        Some(tenant_id),
        Some(json!({ "plan": "free" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Checkout for `pro` creates customer + session.
    let (status, body) = send(
        &app.router,
        Method::POST,
        "/v1/billing/checkout",
        Some(&token),
        Some(tenant_id),
        Some(json!({ "plan": "pro" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["url"], "https://checkout.stripe.test/session_1");
    assert_eq!(mock.calls.lock().unwrap().len(), 2);

    // Portal now succeeds because customer was persisted.
    let (status, body) = send(
        &app.router,
        Method::POST,
        "/v1/billing/portal",
        Some(&token),
        Some(tenant_id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["url"], "https://billing.stripe.test/portal_1");

    // Invalid, expired, missing signatures and livemode=true are rejected.
    let checkout_evt = json!({
        "id": "evt_checkout_1",
        "type": "checkout.session.completed",
        "livemode": false,
        "data": {
            "object": {
                "id": "cs_test_1",
                "customer": "cus_mock_1",
                "subscription": "sub_test_1",
                "client_reference_id": tenant_id.to_string(),
                "metadata": { "tenant_id": tenant_id.to_string(), "plan": "pro" }
            }
        }
    });
    assert_eq!(
        send_webhook(&app.router, &checkout_evt, None).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_webhook(&app.router, &checkout_evt, Some("t=1700000000,v1=deadbeef"))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let mut live_evt = checkout_evt.clone();
    live_evt["livemode"] = json!(true);
    let live_sig = sign_payload(&live_evt, Utc::now().timestamp());
    assert_eq!(
        send_webhook(&app.router, &live_evt, Some(&live_sig))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );

    // Valid checkout.session.completed promotes tenant to Pro and publishes BillingPlanChanged.
    let sig = sign_payload(&checkout_evt, Utc::now().timestamp());
    let (status, ack) = send_webhook(&app.router, &checkout_evt, Some(&sig)).await;
    assert_eq!(status, StatusCode::OK, "{ack}");
    assert_eq!(ack, json!({ "received": true, "duplicate": false }));

    // Replaying the same event_id is idempotent.
    let (status, ack) = send_webhook(&app.router, &checkout_evt, Some(&sig)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ack, json!({ "received": true, "duplicate": true }));

    let email = next_billing_email(&mut sub, "ceo@acme.test").await;
    assert!(matches!(
        email,
        AccountEmail::BillingPlanChanged {
            plan: Plan::Pro,
            test_mode: true,
            ..
        }
    ));

    // Active subscription blocks a second checkout (409 Conflict).
    let (status, _) = send(
        &app.router,
        Method::POST,
        "/v1/billing/checkout",
        Some(&token),
        Some(tenant_id),
        Some(json!({ "plan": "business" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // customer.subscription.updated upgrades to Business + sets cancel_at_period_end.
    let period_end = Utc::now().timestamp() + 2_592_000;
    let updated_evt = json!({
        "id": "evt_sub_upd_1",
        "type": "customer.subscription.updated",
        "livemode": false,
        "data": {
            "object": {
                "id": "sub_test_1",
                "customer": "cus_mock_1",
                "status": "active",
                "cancel_at_period_end": true,
                "current_period_end": period_end,
                "items": { "data": [{ "price": { "id": PRICE_BUSINESS } }] }
            }
        }
    });
    let sig = sign_payload(&updated_evt, Utc::now().timestamp());
    let (status, _) = send_webhook(&app.router, &updated_evt, Some(&sig)).await;
    assert_eq!(status, StatusCode::OK);

    let email = next_billing_email(&mut sub, "ceo@acme.test").await;
    assert!(matches!(
        email,
        AccountEmail::BillingPlanChanged {
            plan: Plan::Business,
            ..
        }
    ));

    // invoice.payment_failed sets past_due while keeping Business plan (grace period).
    let failed_evt = json!({
        "id": "evt_inv_fail_1",
        "type": "invoice.payment_failed",
        "livemode": false,
        "data": {
            "object": {
                "id": "in_test_1",
                "customer": "cus_mock_1",
                "subscription": "sub_test_1"
            }
        }
    });
    let sig = sign_payload(&failed_evt, Utc::now().timestamp());
    let (status, _) = send_webhook(&app.router, &failed_evt, Some(&sig)).await;
    assert_eq!(status, StatusCode::OK);

    let (_, overview) = send(
        &app.router,
        Method::GET,
        "/v1/billing",
        Some(&token),
        Some(tenant_id),
        None,
    )
    .await;
    assert_eq!(overview["plan"], "business");
    assert_eq!(overview["subscription"]["status"], "past_due");
    assert_eq!(overview["subscription"]["cancel_at_period_end"], true);

    let email = next_billing_email(&mut sub, "ceo@acme.test").await;
    assert!(matches!(
        email,
        AccountEmail::BillingPaymentFailed {
            plan: Plan::Business,
            ..
        }
    ));

    // customer.subscription.deleted downgrades back to Free.
    let deleted_evt = json!({
        "id": "evt_sub_del_1",
        "type": "customer.subscription.deleted",
        "livemode": false,
        "data": {
            "object": {
                "id": "sub_test_1",
                "customer": "cus_mock_1",
                "status": "canceled"
            }
        }
    });
    let sig = sign_payload(&deleted_evt, Utc::now().timestamp());
    let (status, _) = send_webhook(&app.router, &deleted_evt, Some(&sig)).await;
    assert_eq!(status, StatusCode::OK);

    let email = next_billing_email(&mut sub, "ceo@acme.test").await;
    assert!(matches!(
        email,
        AccountEmail::BillingPlanChanged {
            plan: Plan::Free,
            ..
        }
    ));

    // Late webhook for a deleted tenant returns 200 OK cleanly.
    sqlx::query("DELETE FROM tenants WHERE id = $1")
        .bind(tenant_id)
        .execute(&pool)
        .await
        .unwrap();
    let late_evt = json!({
        "id": "evt_late_1",
        "type": "checkout.session.completed",
        "livemode": false,
        "data": {
            "object": {
                "customer": "cus_mock_1",
                "subscription": "sub_test_2",
                "metadata": { "tenant_id": tenant_id.to_string(), "plan": "pro" }
            }
        }
    });
    let sig = sign_payload(&late_evt, Utc::now().timestamp());
    let (status, ack) = send_webhook(&app.router, &late_evt, Some(&sig)).await;
    assert_eq!(status, StatusCode::OK, "{ack}");
}

#[sqlx::test(migrator = "taut_db::MIGRATOR")]
async fn enforces_max_paid_tenants_and_rate_limits(pool: PgPool) {
    let (stripe_url, _) = mock_stripe().await;
    let mut cfg = configured_stripe(stripe_url);
    cfg.max_paid_tenants = 1;
    cfg.rate_limit_per_minute = 2;

    let app = build_app_with_limiter(pool.clone(), cfg, local_redis()).await;
    let (paid_tenant_id, paid_owner_id) = seed_tenant(&pool, "paid-one", "paid@test.taut").await;
    sqlx::query("UPDATE tenants SET plan = 'pro' WHERE id = $1")
        .bind(paid_tenant_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tenant_subscriptions (tenant_id, stripe_customer_id, status)
         VALUES ($1, 'cus_existing', 'active')",
    )
    .bind(paid_tenant_id)
    .execute(&pool)
    .await
    .unwrap();

    let (free_tenant_id, free_owner_id) = seed_tenant(&pool, "free-two", "free@test.taut").await;
    let free_token = token_for(&app.keys, free_owner_id, 0);

    // Second tenant hits max_paid_tenants = 1 when attempting checkout.
    let (status, body) = send(
        &app.router,
        Method::POST,
        "/v1/billing/checkout",
        Some(&free_token),
        Some(free_tenant_id),
        Some(json!({ "plan": "pro" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "paid_plan_limit_reached");

    // Portal rate limit allows 2 calls per minute and returns 429 on the 3rd.
    let paid_token = token_for(&app.keys, paid_owner_id, 0);
    for expected in [
        StatusCode::OK,
        StatusCode::OK,
        StatusCode::TOO_MANY_REQUESTS,
    ] {
        let (status, _) = send(
            &app.router,
            Method::POST,
            "/v1/billing/portal",
            Some(&paid_token),
            Some(paid_tenant_id),
            None,
        )
        .await;
        assert_eq!(status, expected);
    }
}

async fn next_billing_email(subscriber: &mut async_nats::Subscriber, to: &str) -> AccountEmail {
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(message) = subscriber.next().await {
            if let Ok(email) = serde_json::from_slice::<AccountEmail>(&message.payload)
                && email.to() == to
            {
                return email;
            }
        }
        panic!("nats subscription closed");
    })
    .await
    .expect("billing email published on nats")
}
