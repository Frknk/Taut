-- Stripe Test Mode billing state (docs/adr/0017).
-- `tenant_subscriptions` is scoped by tenant_id with Row-Level Security; `stripe_webhook_events`
-- deduplicates Stripe deliveries globally (`system_tx()` only) and carries no tenant_id.

CREATE TABLE tenant_subscriptions (
    tenant_id              uuid PRIMARY KEY REFERENCES tenants (id) ON DELETE CASCADE,
    stripe_customer_id     text UNIQUE,
    stripe_subscription_id text UNIQUE,
    stripe_price_id        text,
    status                 text NOT NULL DEFAULT 'active'
                           CHECK (status IN ('active', 'trialing', 'past_due', 'canceled', 'incomplete')),
    cancel_at_period_end   boolean NOT NULL DEFAULT false,
    current_period_end     timestamptz,
    updated_at             timestamptz NOT NULL DEFAULT now()
);

GRANT SELECT, INSERT, UPDATE, DELETE ON tenant_subscriptions TO taut_app;

ALTER TABLE tenant_subscriptions ENABLE ROW LEVEL SECURITY;

CREATE POLICY tenant_isolation ON tenant_subscriptions
    AS PERMISSIVE FOR ALL TO taut_app
    USING (tenant_id = current_tenant_id())
    WITH CHECK (tenant_id = current_tenant_id());

CREATE TABLE stripe_webhook_events (
    event_id    text PRIMARY KEY,
    event_type  text NOT NULL,
    received_at timestamptz NOT NULL DEFAULT now()
);
