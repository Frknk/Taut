# ADR 0016: Separación de producción en dos VPS Always Free de OCI

- **Estado:** Aceptado
- **Fecha:** 2026-12-16

## Contexto

En una sola VPS `VM.Standard.E2.1.Micro` de Oracle Cloud (1/8 OCPU AMD, 954 MiB RAM + 2 GiB swap),
los 11 contenedores de Taut superan la RAM física incluso en reposo (629 MiB RAM + 381 MiB swap).
En las pruebas mixtas ([2026-10-21](../loadtest/2026-10-21-vps-mixta.md),
[2026-10-22](../loadtest/2026-10-22-auth-memoria.md)), el techo quedó en 1×–1,5× por contención de
CPU y memoria entre Caddy (hasta 192 MiB / ~300 % CPU), PostgreSQL/TimescaleDB (limitado a 320 MiB
y `shared_buffers=64MB`), `auth` (Argon2id) y el pipeline de chequeos + NATS. El nivel Always Free
de OCI incluye hasta **dos** instancias `VM.Standard.E2.1.Micro` en la misma subred privada VCN
(`10.0.0.0/24`).

## Decisión

Dividir el despliegue de producción en dos nodos `VM.Standard.E2.1.Micro` conectados por la subred
privada VCN (`10.0.0.0/24`), versionando las plantillas sin secretos en `infra/vps/`:

- **Nodo Edge / Web (`vps-edge`, `infra/vps/edge/`)**: `caddy` (256 MiB, `GOMEMLIMIT=200MiB`),
  `redis` (64 MiB, `--requirepass`), `api` (96 MiB), `auth` (128 MiB) y `status-bff` (96 MiB).
  Caddy mantiene la configuración de Cloudflare ([ADR 0015](0015-cloudflare-proxy.md)) y agrega en
  `127.0.0.1:9100` las métricas de los 7 servicios (los 3 locales y los 4 workers por VCN).
- **Nodo Data + Workers (`vps-data` / `dbf`, `infra/vps/data/`)**: `postgres`/TimescaleDB (512 MiB,
  `shared_buffers=128MB`, `work_mem=4MB`, `max_connections=60`), `nats` (96 MiB), `scheduler`,
  `checker`, `incidents` y `notifier`. Conserva `name: taut` para reutilizar los volúmenes
  `postgres-data` y `nats-data` sin migración ni pérdida de datos.
- **Seguridad entre nodos**: doble barrera con la Security List de OCI (puertos `5432`, `4222`,
  `6379` y `9101–9104` solo para `10.0.0.0/24`) y `infra/vps/firewall.sh` (`DOCKER-USER` con
  `conntrack --ctorigdstport` restringido al `/32` privado de la VM par), más contraseñas en
  PostgreSQL y Redis. Sin cambios en el código Rust ni reconstrucción de imágenes (`linux/amd64`).

## Alternativas consideradas

- **Migrar a `VM.Standard.A1.Flex` (ARM64)**: ofrece hasta 4 OCPU y 24 GB RAM Always Free, pero
  `sa-saopaulo-1` suele carecer de capacidad gratuita y exigiría compilar las 7 imágenes para
  `linux/arm64` en `.github/workflows/build.yml`.
- **Dejar `redis` en el nodo Data**: haría cruzar la VCN a cada petición de `status-bff`, rate
  limit de `api` y sesión de `auth`. En `vps-edge`, el 99,8 % de las lecturas a Redis son locales y
  solo `scheduler` cruza la VCN cada ~5 s para el lock de líder.
- **Migrar PostgreSQL a la VM nueva para conservar la IP pública de `dbf`**: evitaría actualizar
  el registro `A` en Cloudflare, pero obligaría a parar escrituras y volcar/restaurar TimescaleDB.
  Dejar los datos en `dbf` permite validar `vps-edge` antes del cutover y revertir cambiando solo el
  DNS.

## Consecuencias

- **Aislamiento de carga**: los picos públicos de Caddy/status-bff/Argon2id ya no compiten por CPU
  ni RAM con PostgreSQL ni con el pipeline de chequeos, y PostgreSQL duplica `shared_buffers` y
  `work_mem`.
- **Latencia interna mínima**: las consultas de `api`/`auth`/`status-bff` (cache miss) hacia
  PostgreSQL y NATS cruzan la subred privada VCN (~0,3 ms).
- **Operación de dos nodos**: `docker compose pull && up -d` se ejecuta en ambos hosts y
  `loadtest/vps-demo.sh` coordina `VPS_EDGE` (métricas, caché, captcha) y `VPS_DATA` (`psql` y
  `docker stats` de ambos nodos).
