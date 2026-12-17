# Registros de decisiones de arquitectura (ADR)

Un ADR documenta una decisión que cuesta revertir: qué se decidió, en qué contexto, qué
alternativas había y qué consecuencias acepta el equipo. Se escribe cuando se toma la decisión, no
después, y no se edita para cambiarla: una decisión nueva reemplaza a la anterior con otro ADR.

## Convenciones

- Un archivo por decisión en esta carpeta: `NNNN-titulo-en-kebab-case.md`, con cuatro dígitos
  correlativos (`0001`, `0002`, ...).
- Estados: **Propuesto** (en discusión), **Aceptado** (vigente), **Reemplazado por ADR NNNN**.
- Plantilla: [0000-plantilla.md](0000-plantilla.md). Copiarla, numerar y completar las secciones;
  entre 25 y 60 líneas, sin relleno.
- En español, con identificadores, comandos y nombres de archivos en inglés tal como son
  ([ADR 0004](0004-idioma-codigo-ingles-docs-espanol.md)).
- Si un PR cambia una decisión registrada, incluye el ADR nuevo en el mismo PR y enlázalo desde
  el que reemplaza.

## Índice

| ADR  | Título                                                     | Estado   | Fecha      |
| ---- | ---------------------------------------------------------- | -------- | ---------- |
| 0001 | [Monorepo con Cargo workspace y backend 100 % Rust](0001-monorepo-cargo-workspace-rust.md) | Aceptado | 2026-10-15 |
| 0002 | [TimescaleDB dentro de PostgreSQL para los resultados](0002-timescaledb-en-postgresql.md)    | Aceptado | 2026-10-15 |
| 0003 | [Tooling: just, lefthook, Conventional Commits, bun, oxlint y oxfmt](0003-tooling-just-lefthook-bun-oxc.md) | Aceptado | 2026-10-15 |
| 0004 | [Idioma: código en inglés, documentación en español](0004-idioma-codigo-ingles-docs-espanol.md) | Aceptado | 2026-10-15 |
| 0005 | [Frontend SvelteKit como SPA estática](0005-frontend-sveltekit-spa-estatica.md)              | Aceptado | 2026-10-15 |
| 0006 | [Licencia MIT para el repositorio](0006-licencia-mit.md)                                     | Aceptado | 2026-10-15 |
| 0007 | [Design system «Taut UI» basado en Kumo](0007-design-system-taut-ui.md)                      | Aceptado | 2026-10-16 |
| 0008 | [Servicio auth separado, tokens EdDSA y membresías usuario–tenant](0008-auth-service-eddsa-memberships.md) | Aceptado | 2026-10-16 |
| 0009 | [bits-ui como base de los componentes interactivos](0009-bits-ui-componentes-accesibles.md) | Aceptado | 2026-10-16 |
| 0010 | [Row-Level Security por tenant con un rol sin login](0010-row-level-security-por-tenant.md) | Aceptado | 2026-10-18 |
| 0011 | [Pruebas de carga con k6 en modelo abierto, semilla SQL y Prometheus local](0011-pruebas-de-carga-k6.md) | Aceptado | 2026-10-19 |
| 0012 | [Planes free, pro y business sin facturación](0012-planes-de-prototipo.md) | Aceptado | 2026-10-19 |
| 0013 | [Captcha con Cloudflare Turnstile en registro, login y recuperación](0013-captcha-cloudflare-turnstile.md) | Aceptado | 2026-10-27 |
| 0014 | [Correo de producción con OCI Email Delivery](0014-correo-oci-email-delivery.md) | Aceptado | 2026-10-27 |
| 0015 | [Cloudflare como proxy delante de la VPS](0015-cloudflare-proxy.md) | Aceptado | 2026-12-01 |
| 0016 | [Separación de producción en dos VPS Always Free de OCI](0016-separacion-en-dos-vps-oci.md) | Aceptado | 2026-12-16 |
| 0017 | [Servicio `taut-billing` para pseudo-facturación con Stripe Test Mode](0017-servicio-billing-stripe-test-mode.md) | Aceptado | 2026-12-16 |
