# Reporte de carga: separación en dos VPS Always Free de OCI (2026-12-16)

| Campo     | Valor                                                                                                                     |
| --------- | ------------------------------------------------------------------------------------------------------------------------- |
| Fecha     | 2026-12-16, 18:38–19:33 UTC                                                                                               |
| Commit    | `d904443` en ambos nodos (`ghcr.io/frknk/taut-*:main`)                                                                    |
| testid    | sostenida: `20261216T183858Z-status-page`; mixta: `20261216T192453Z-mixed`                                                |
| k6        | 2.3.0 en contenedor en el Mac, directo al origen `163.176.59.207` (~89 ms de RTT, sin Cloudflare)                         |
| Veredicto | **0 errores hasta 3× (56 570 peticiones)**: página de estado bajo SLO hasta 3× (p95 154 ms); panel 3–5× más rápido        |

## Resumen

Se dividió el despliegue de una sola VPS `VM.Standard.E2.1.Micro` a dos instancias iguales en la
misma subred privada VCN (`10.0.0.0/24`) de OCI ([ADR 0016](../adr/0016-separacion-en-dos-vps-oci.md)):
`vps-edge` (`caddy`, `redis`, `api`, `auth`, `status-bff`) y `vps-data` (`postgres`/TimescaleDB
con 512 MiB y `shared_buffers=128MB`, `nats`, `scheduler`, `checker`, `incidents`, `notifier`).

Con el mismo escenario de 1 VPS ([2026-10-21-vps-mixta-copia.md](2026-10-21-vps-mixta-copia.md) y
[2026-10-22-vps-comparacion.md](2026-10-22-vps-comparacion.md)):

- **Sostenida (50 req/s, 3 min):** p95 baja de **166 ms a 91,9 ms** (−45 %, casi pura latencia de
  red de ~89 ms), p99 de 218 ms a 122,4 ms, máximo de 465 ms a 168,5 ms, 0 errores.
- **Mixta (`1×`, `1,5×`, `2×`, `3×`, escalones de 2 min):** **0 errores en 56 570 peticiones** (solo
  1 iteración descartada). La página de estado cumple el SLO de 300 ms incluso a **3×** (p95
  154,2 ms frente a caída total con ~100 % de errores en 1 VPS). Los logins bajan de 3–5,7 s a
  0,39–0,80 s y el panel pasa de 2,05 s a 587 ms en 2× (725 ms en 3×).
- **Nuevo límite visible:** `vps-edge` tiene holgura de sobra (Caddy en 88 de 256 MiB a 3×); el
  cuello de botella residual queda aislado en la CPU de PostgreSQL en `vps-data` para las lecturas
  del panel (`kind:panel` p95 417–725 ms).

## Entorno

| Campo         | Valor                                                                                                                  |
| ------------- | ---------------------------------------------------------------------------------------------------------------------- |
| `vps-edge`    | OCI `VM.Standard.E2.1.Micro` (`sa-saopaulo-1`, `10.0.0.127` / `163.176.59.207`), 952 MiB RAM + 2 GiB swap              |
| `vps-data`    | OCI `VM.Standard.E2.1.Micro` (`dbf`, `10.0.0.91`), 954 MiB RAM + 2 GiB swap, volúmenes `postgres-data` y `nats-data`   |
| Configuración | Caddy 256 MiB (`GOMEMLIMIT=200MiB`), auth 128 MiB (`MAX_CONCURRENT_HASHES=2`), Postgres 512 MiB (`shared_buffers=128MB`, `work_mem=4MB`, `max_connections=60`) |
| Datos         | Sostenida: 5 páginas `lt-s-01`…`05`. Mixta: +20 tenants `lt-m-*` × 10 monitores a 60 s (~1,87 M filas en `check_results`) |
| Cliente       | `loadtest/vps-demo.sh` en el Mac (`ORIGIN_IP=163.176.59.207`, túnel `:9100` a `vps-edge`, `docker stats` en ambos nodos) |

## Resultados: sostenida (50 req/s sobre página de estado)

| Medida (fase estable, 9 000 req) | 1 VPS (22-10-2026) | 2 VPS (16-12-2026) | Cambio  |
| -------------------------------- | -----------------: | -----------------: | ------: |
| Errores / descartadas            |              0 / 0 |              0 / 0 |       — |
| p50                              |            90,0 ms |            89,3 ms |   −0,8 % |
| p95                              |           166,0 ms |        **91,9 ms** | **−45 %** |
| p99                              |           218,0 ms |       **122,4 ms** | **−44 %** |
| Máximo                           |           465,0 ms |       **168,5 ms** | **−64 %** |

## Resultados: prueba mixta (1 VPS vs. 2 VPS)

Escalones de 120 s a `1×`, `1,5×`, `2×` y `3×` (3 000 pestañas de estado a 100 req/s, 60 usuarios
del panel, 180 visitas nuevas/min, 6 logins/min, 60 heartbeats/min y 200 monitores activos).
Referencia de 1 VPS: `2026-10-21-vps-mixta-copia.md` (`1×–2×`) y `2026-10-21-vps-mixta.md` (`3×`).

| Escalón | Página de estado (1 VPS → **2 VPS**) | Panel (1 VPS → **2 VPS**) | Visitas nuevas p95 (1 → **2 VPS**) | Logins p95 (1 → **2 VPS**) | Heartbeats p95 (1 → **2 VPS**) | Errores (2 VPS) |
| ------- | ------------------------------------ | ------------------------- | ---------------------------------- | -------------------------- | ------------------------------ | --------------: |
| 1×      | 527 ms → **93,5 ms** (−82 %)         | 1,86 s → **417 ms** (−78 %) | 393 ms → **260 ms**                | 4,72 s → **417 ms** (−91 %) | 1,19 s → **194 ms** (−84 %)    |          0,00 % |
| 1,5×    | 564 ms → **108 ms** (−81 %)          | 1,27 s → **476 ms** (−63 %) | 388 ms → **259 ms**                | 5,67 s → **521 ms** (−91 %) | 950 ms → **265 ms** (−72 %)    |          0,00 % |
| 2×      | 1,30 s → **115 ms** (−91 %)          | 2,05 s → **587 ms** (−71 %) | 599 ms → **256 ms**                | 3,05 s → **394 ms** (−87 %) | 1,57 s → **367 ms** (−77 %)    |          0,00 % |
| 3×      | 60 s (~100 % err) → **154 ms**       | 56 s (~100 % err) → **725 ms** | caída → **263 ms**                 | 60 s → **803 ms**          | caída → **386 ms**             |      **0,00 %** |

- Total de la corrida mixta: **56 570 peticiones HTTP**, **0 errores (`0,00 %`)**, **1 iteración
  descartada** en 33 838 iteraciones.
- Todos los umbrales de página de estado (`p95 < 300 ms`), tasa de errores (`< 1 %`) y lag de
  chequeos pasaron hasta `3×`. Solo `kind:panel` cruzó los 300 ms de p95 (417 ms en 1× a 725 ms en
  3×; mediana 117–127 ms con ~89 ms de RTT).

## Lado servidor: picos de CPU y memoria por nodo (`docker stats`)

| Nodo   | Contenedor        | Pico CPU (%) | Pico memoria / límite |
| ------ | ----------------- | -----------: | --------------------: |
| `edge` | `taut-caddy-1`    |      155,1 % |  **88,0 / 256 MiB**   |
| `edge` | `taut-redis-1`    |       50,1 % |     7,6 / 64 MiB      |
| `edge` | `taut-status-bff-1` |     34,8 % |     8,2 / 96 MiB      |
| `edge` | `taut-auth-1`     |       26,8 % |    22,6 / 128 MiB     |
| `edge` | `taut-api-1`      |        4,6 % |     9,0 / 96 MiB      |
| `data` | `taut-postgres-1` |      472,1 % | **210,2 / 512 MiB**   |
| `data` | `taut-nats-1`     |      100,4 % |    36,6 / 96 MiB      |
| `data` | `taut-checker-1`  |        6,0 % |     9,0 / 96 MiB      |
| `data` | `taut-incidents-1` |       3,2 % |     4,6 / 64 MiB      |
| `data` | `taut-scheduler-1` |       0,7 % |     5,2 / 64 MiB      |
| `data` | `taut-notifier-1` |        0,2 % |     8,7 / 64 MiB      |

## Qué se encontró

- **El aislamiento de Edge y Data elimina el cuello de botella de Caddy y auth.** Caddy bajó de
  saturar 167–192 MiB / 233–326 % CPU a 2× a usar solo **88 MiB / 155 % CPU a 3×**; las visitas
  nuevas quedaron planas en ~260 ms de p95 en todos los escalones.
- **Redis local en `vps-edge` protege las páginas de estado.** Incluso a 3× (100 req/s de estado +
  60 usuarios de panel), `/s/{slug}` respondió con p50 de 89 ms y p95 de 154 ms, sin golpear a
  PostgreSQL.
- **El único techo que queda es la CPU de PostgreSQL para consultas del panel.** A 1×–3×, las
  consultas de detalle (`/v1/monitors/{id}/checks`, `/metrics`) llevan a PostgreSQL a 472 % de CPU
  en el 1/8 de OCPU de `vps-data`, empujando el p95 del panel a 417–725 ms (aunque sin un solo 5xx
  ni timeout del pool). Cachear lecturas del panel en Redis o pasar a un shape con más CPU atacaría
  directamente ese último límite.

## Cómo reproducir

```sh
loadtest/vps-demo.sh sostenida
loadtest/vps-demo.sh mixta-sembrar
SCALES=1,1.5,2,3 STEP_MIXED=120 caffeinate -i loadtest/vps-demo.sh mixta
loadtest/vps-demo.sh mixta-limpiar
```
