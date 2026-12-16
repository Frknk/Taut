# Despliegue en dos VPS Always Free de Oracle Cloud

Plantillas sin secretos para dividir Taut en dos instancias `VM.Standard.E2.1.Micro` (1/8 OCPU AMD,
1 GB RAM cada una) dentro de la misma subred privada VCN de OCI (`10.0.0.0/24`), sin migrar la base
de datos existente ([ADR 0016](../../docs/adr/0016-separacion-en-dos-vps-oci.md)).

## Topología

| Nodo | Carpeta | Servicios | Puertos públicos | Puertos internos VCN |
| --- | --- | --- | --- | --- |
| **`vps-edge`** | `edge/` | `caddy`, `redis`, `api`, `auth`, `status-bff` | `80/tcp`, `443/tcp`, `443/udp` | `6379/tcp` (solo desde `vps-data`) |
| **`vps-data`** (`dbf`) | `data/` | `postgres` (TimescaleDB), `nats`, `scheduler`, `checker`, `incidents`, `notifier` | ninguno (solo SSH `22/tcp`) | `5432/tcp`, `4222/tcp`, `9101-9104/tcp` (solo desde `vps-edge`) |

- El 99,8 % de las llamadas a Redis (`status-bff`, rate limit de `api`, sesiones de `auth`) se
  resuelven en local en `vps-edge`.
- Todo el pipeline de chequeos (`scheduler → nats → checker → nats → incidents → postgres/nats →
  notifier`) corre en local en `vps-data`.
- Caddy en `vps-edge` agrega `/metrics` de los 7 servicios en `127.0.0.1:9100` (locales los 3 HTTP,
  por VCN `:9101-9104` los 4 workers), así que el túnel SSH de `loadtest/vps-demo.sh` sigue usando
  un único puerto.

## Seguridad entre nodos (doble barrera)

1. **OCI Security List**: solo `22/tcp`, `80/tcp`, `443/tcp` y `443/udp` abiertos a internet;
   `5432`, `4222`, `6379` y `9101-9104` limitados a `10.0.0.0/24`.
2. **`DOCKER-USER` (`firewall.sh`)**: en cada VM restringe los puertos internos únicamente a la IP
   privada `/32` de la VM par. Se instala como unidad `taut-firewall.service` tras `docker.service`
   para persistir tras reinicios.
3. **Credenciales**: `POSTGRES_PASSWORD` y `REDIS_PASSWORD` en `/opt/taut/.env` (permisos `600`).

## Operación habitual

```sh
# Actualizar imágenes en ambos nodos
ssh vps-data 'cd /opt/taut && docker compose pull && docker compose up -d'
ssh vps-edge 'cd /opt/taut && docker compose pull && docker compose up -d'

# Actualizar el panel SPA (compilar en local y sincronizar a vps-edge)
cd web && bun run build
rsync -av --delete web/build/ vps-edge:/opt/taut/web/

# Verificar firewall en ambos nodos
ssh vps-edge 'sudo iptables -L DOCKER-USER -n -v'
ssh vps-data 'sudo iptables -L DOCKER-USER -n -v'
```

## Rollback

Si hubiera que volver al despliegue original en `dbf`, basta con:
1. Apuntar el registro `A` de `taut.lat` en Cloudflare de vuelta a la IP pública de `dbf`.
2. Restaurar `/opt/taut/compose.yml.bak-pre-split` y `.env.bak-pre-split` en `dbf` y ejecutar
   `docker compose up -d`.
