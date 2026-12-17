//! Authentication and tenant membership extractor for `taut-billing`.
//!
//! Only signed-in users (JWT bearer tokens issued by `taut-auth`) are accepted; API keys are
//! rejected with `401`. Membership and tenant metadata are queried inside a tenant-scoped
//! transaction (`taut_db::begin_tenant`) so Row-Level Security enforces isolation.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use chrono::{DateTime, Utc};
use taut_http::AppError;
use taut_http::layers::TENANT_ID_HEADER;
use taut_identity::bearer::{self, Credential};
use uuid::Uuid;

use crate::AppState;

/// Authenticated user acting on a specific tenant.
#[derive(Debug, Clone)]
pub struct BillingTenant {
    /// Selected tenant ID (`X-Tenant-Id`).
    pub tenant_id: Uuid,
    /// Tenant URL slug.
    pub tenant_slug: String,
    /// Tenant display name.
    pub tenant_name: String,
    /// Current commercial plan stored on `tenants`.
    pub plan: taut_model::Plan,
    /// Caller's user ID.
    pub user_id: Uuid,
    /// Caller's email address (used when creating a Stripe customer).
    pub user_email: String,
    /// Caller's role in this tenant (`owner` or `member`).
    pub role: String,
    /// When the caller last proved their password.
    pub auth_time: DateTime<Utc>,
}

impl BillingTenant {
    /// Fails with `403` unless the caller is an `owner` of the tenant.
    pub fn require_owner(&self) -> Result<(), AppError> {
        if self.role == "owner" {
            Ok(())
        } else {
            Err(AppError::Forbidden("owner role required".to_owned()))
        }
    }

    /// Fails with `403 reauth_required` unless the caller authenticated within the last five
    /// minutes (`POST /v1/auth/reauth`).
    pub fn require_recent_auth(&self) -> Result<(), AppError> {
        let age = Utc::now()
            .signed_duration_since(self.auth_time)
            .num_seconds();
        if age <= taut_identity::claims::RECENT_AUTH_SECS {
            Ok(())
        } else {
            Err(AppError::Denied {
                code: "reauth_required",
                message: "confirm your password to continue".to_owned(),
            })
        }
    }
}

impl FromRequestParts<AppState> for BillingTenant {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let token = match bearer::credential(&parts.headers) {
            Some(Credential::Jwt(token)) => token,
            Some(Credential::ApiKey(_)) => {
                return Err(AppError::Unauthorized(
                    "api keys are not accepted on this route".to_owned(),
                ));
            }
            None => return Err(AppError::Unauthorized("missing bearer token".to_owned())),
        };
        let claims = state
            .verifier
            .verify_access(token)
            .await
            .map_err(|err| AppError::Unauthorized(err.to_string()))?;

        let tenant_id = tenant_header(parts)?
            .ok_or_else(|| AppError::BadRequest(format!("missing {TENANT_ID_HEADER} header")))?;

        let span = tracing::Span::current();
        span.record("user_id", tracing::field::display(claims.sub));
        span.record("tenant_id", tracing::field::display(tenant_id));

        let mut tx = state.tenant_tx(tenant_id).await?;
        let row = sqlx::query!(
            r#"
            SELECT t.slug, t.name, t.plan AS "plan: taut_model::Plan", m.role, u.email
            FROM memberships m
            JOIN tenants t ON t.id = m.tenant_id
            JOIN users u ON u.id = m.user_id
            WHERE m.tenant_id = $1 AND m.user_id = $2
            "#,
            tenant_id,
            claims.sub,
        )
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;

        let row = row.ok_or_else(|| AppError::Denied {
            code: "not_a_member",
            message: "you are not a member of this tenant".to_owned(),
        })?;

        Ok(Self {
            tenant_id,
            tenant_slug: row.slug,
            tenant_name: row.name,
            plan: row.plan,
            user_id: claims.sub,
            user_email: row.email,
            role: row.role,
            auth_time: claims.authenticated_at(),
        })
    }
}

fn tenant_header(parts: &Parts) -> Result<Option<Uuid>, AppError> {
    let Some(header) = parts.headers.get(TENANT_ID_HEADER) else {
        return Ok(None);
    };
    header
        .to_str()
        .ok()
        .and_then(|value| Uuid::parse_str(value.trim()).ok())
        .map(Some)
        .ok_or_else(|| AppError::BadRequest(format!("{TENANT_ID_HEADER} must be a tenant id")))
}
