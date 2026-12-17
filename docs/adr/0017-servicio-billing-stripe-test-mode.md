# ADR 0017: Servicio `taut-billing` para pseudo-facturación con Stripe Test Mode

- **Estado:** Aceptado
- **Fecha:** 2026-12-16

## Contexto

Los planes `free`, `pro` y `business` ([ADR 0012](0012-planes-de-prototipo.md)) se asignaban
únicamente desde CLI con `just tenant-plan`. Para demostrar capacidades completas de SaaS
multi-tenant (autoservicio, webhooks firmados, idempotencia y correos transaccionales por eventos)
sin procesar cobros reales, Taut incorpora un módulo de pseudo-facturación en Stripe Test Mode.

## Decisión

- **Microservicio independiente `services/billing` (`taut-billing`, puerto `8087`)**: expone
  `GET /v1/billing` (cuotas y uso real para cualquier miembro), `POST /v1/billing/checkout` y
  `POST /v1/billing/portal` (solo `owner` con reautenticación reciente), más
  `POST /v1/webhooks/stripe` verificado con `taut_identity::webhook::verify`.
- **Cliente REST ligero con `reqwest`**: sin crates de SDK de terceros; las llamadas a Stripe van
  codificadas como formulario (`url::form_urlencoded`). Las claves de producción (`sk_live_*`) y
  los webhooks con `livemode: true` se rechazan de forma explícita.
- **Modo fallback limpio**: si las variables `TAUT_BILLING__STRIPE_*` están vacías, el servicio
  arranca igualmente en desarrollo y producción sirviendo cuotas y uso en `/settings/billing`.
- **Protección de capacidad**: `TAUT_BILLING__MAX_PAID_TENANTS` limita el total de organizaciones
  en `pro`/`business` antes de abrir Checkout (`403 paid_plan_limit_reached`) y Redis limita las
  sesiones de Checkout y Portal por minuto (`TAUT_BILLING__RATE_LIMIT_PER_MINUTE`, `429`).
- **Base de datos y eventos**: `Plan` y `PlanLimits` pasan a `taut-model`; la migración añade
  `tenant_subscriptions` (con RLS por `tenant_id`) y `stripe_webhook_events` (idempotencia global
  vía `system_tx()`). Los cambios de plan y fallos de cobro publican `AccountEmail` en
  `ACCOUNTS_STREAM` (`tenants.billing_*`) para que `taut-notifier` envíe los correos.
- **Reglas de ciclo de vida**: Checkout cubre `free` → `pro`/`business` ($19/$49 mensuales); los
  cambios entre planes pagados, facturas y cancelaciones van por el Customer Portal. `past_due`
  mantiene cuotas en período de gracia y cancelar aplica downgrade suave a `free` sin borrar ni
  pausar monitores existentes. `taut-api` queda desacoplado de Stripe.

## Alternativas consideradas

- **Módulo dentro de `taut-api`**: ahorraba un contenedor, pero mezclaba un cliente HTTP externo y
  webhooks públicos sin sesión en el plano de control principal.
- **Crate SDK de Stripe**: añadía decenas de dependencias transitivas y fricción con `cargo-deny`.

## Consecuencias

- En `vps-edge` ([ADR 0016](0016-separacion-en-dos-vps-oci.md)), `billing` ocupa `64m` de límite
  de memoria y `Caddyfile` enruta `/v1/billing*` y `/v1/webhooks/stripe` antes de `/v1/*`.
- `just tenant-plan` sigue vigente como atajo operativo en desarrollo y pruebas locales.
