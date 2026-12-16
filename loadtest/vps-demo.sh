#!/usr/bin/env bash
# Las pruebas de la demo contra la VPS (https://taut.lat), con Grafana local en vivo.
#
#   loadtest/vps-demo.sh sostenida   3 min a 50 req/s sobre la página de estado
#   loadtest/vps-demo.sh pico        5 req/s, 1 min a 25 req/s, de vuelta a 5
#   loadtest/vps-demo.sh ambas       una detrás de otra
#   loadtest/vps-demo.sh escalones   1 min por escalón: 5, 10, 20, 30, 40 y 50 req/s
#   loadtest/vps-demo.sh preparar    solo el túnel y Grafana, sin carga (antes de la clase)
#   loadtest/vps-demo.sh cache 0     apaga la caché de status-bff en la VPS (30 la vuelve a encender)
#   loadtest/vps-demo.sh captcha prueba  auth acepta el token falso de k6 (real vuelve a la clave del .env)
#   loadtest/vps-demo.sh mixta-sembrar  siembra los tenants lt-m-* de la prueba mixta (200 monitores a 60 s)
#   loadtest/vps-demo.sh mixta       prueba mixta en escalones de usuarios (scenarios/mixed.js), ~12 min
#   loadtest/vps-demo.sh mixta-limpiar  borra los tenants lt-m-* para que sus monitores dejen de chequear
#
# Las tasas se cambian por entorno: RATE=20 loadtest/vps-demo.sh sostenida,
# SPIKE_BASE=5 SPIKE_PEAK=40 loadtest/vps-demo.sh pico, RATES=25,50,100 loadtest/vps-demo.sh escalones.
#
# La mixta se ajusta con SCALES=0.5,1,2,3, STEP_MIXED=180 (segundos por escalón) y el resto de variables de mixed.js
# (VIEWERS, PANEL_USERS…), que pasan por MIXED_ARGS: MIXED_ARGS="-e VIEWERS=500".
#
# Requisitos: `ssh vps-edge` y `ssh vps-data` (o `VPS_EDGE=vps VPS_DATA=vps` para 1 sola VPS),
# Docker (OrbStack) corriendo y la semilla lt-s-01…05 cargada en PostgreSQL. Grafana queda en
# http://localhost:3000 (filtra por el testid que imprime al final).
set -euo pipefail
cd "$(dirname "$0")/.."

TARGET="${TARGET:-https://taut.lat}"
# Despliegue en 2 nodos (docs/adr/0016-separacion-en-dos-vps-oci.md): vps-edge sirve Caddy,
# api, auth, status-bff, Redis y el proxy de métricas (:9100); vps-data (dbf) corre PostgreSQL,
# NATS y los workers. Para apuntar a una sola VPS: VPS_EDGE=vps VPS_DATA=vps.
VPS_EDGE="${VPS_EDGE:-vps-edge}"
VPS_DATA="${VPS_DATA:-vps-data}"
# Cloudflare va delante de taut.lat (docs/adr/0015-cloudflare-proxy.md). k6 mide la VPS y no el
# borde: dentro de su contenedor el dominio resuelve a esta IP de origen, con el mismo
# certificado. ORIGIN_IP= (vacía) hace pasar la prueba por Cloudflare.
ORIGIN_IP="${ORIGIN_IP-163.176.59.207}"
RATE="${RATE:-50}"
DURATION="${DURATION:-3m}"
SPIKE_BASE="${SPIKE_BASE:-5}"
SPIKE_PEAK="${SPIKE_PEAK:-25}"
RATES="${RATES:-5,10,20,30,40,50}"
SCALES="${SCALES:-0.5,1,2,3}"
# Tamaño de la semilla mixta y destino de sus chequeos: la VPS no deja chequear direcciones
# internas, así que los monitores le piden /v1/ping a la propia VPS por internet.
LT_MIXED_TENANTS="${LT_MIXED_TENANTS:-20}"
LT_MIXED_MONITORS="${LT_MIXED_MONITORS:-10}"
LT_MIXED_DAYS="${LT_MIXED_DAYS:-7}"
MIXED_ECHO_URL="${MIXED_ECHO_URL:-$TARGET/v1/ping}"
STEP_S="${STEP_S:-60}"
# Prometheus local con la configuración que lee la VPS por el túnel.
OBS_DIR="${OBS_DIR:-$HOME/.cache/taut-vps-obs}"

usage() {
  sed -n '2,19p' "$0" | sed 's/^# \{0,1\}//'
  exit 1
}

# Túnel de métricas: 127.0.0.1:9100 del Mac → métricas de los servicios en la VPS.
tunnel() {
  if curl -fs -o /dev/null --max-time 3 http://127.0.0.1:9100/status-bff; then
    echo "túnel de métricas: ya activo"
    return
  fi
  echo "túnel de métricas: abriendo hacia $VPS_EDGE"
  ssh -f -N -o ServerAliveInterval=15 -o ExitOnForwardFailure=yes \
    -L 127.0.0.1:9100:127.0.0.1:9100 "$VPS_EDGE"
  curl -fs -o /dev/null --max-time 5 http://127.0.0.1:9100/status-bff \
    || { echo "el túnel no responde: ¿está arriba Caddy en $VPS_EDGE?" >&2; exit 1; }
}

# Prometheus y Grafana locales apuntando a la VPS en vez de al stack local.
observability() {
  mkdir -p "$OBS_DIR"
  {
    cat <<'EOF'
global:
  scrape_interval: 5s
  scrape_timeout: 4s
scrape_configs:
  - job_name: taut
    static_configs:
EOF
    for s in api auth scheduler checker incidents notifier status-bff; do
      printf '      - targets: ["host.docker.internal:9100"]\n        labels: { service: %s, __metrics_path__: /%s }\n' "$s" "$s"
    done
  } > "$OBS_DIR/prometheus.yml"
  cat > "$OBS_DIR/override.yml" <<EOF
services:
  prometheus:
    volumes:
      - $OBS_DIR/prometheus.yml:/etc/prometheus/prometheus.yml:ro
EOF
  docker compose -f compose.yaml -f "$OBS_DIR/override.yml" --profile obs \
    up -d --no-deps prometheus grafana >/dev/null
  echo "Grafana: http://localhost:3000 (tableros «Taut: servicios» y «k6»)"
}

# Fija el host de TARGET a ORIGIN_IP en el contenedor de k6 (extra_hosts), para todos los
# `docker compose` que siguen, incluido el de `just loadtest`.
origin() {
  if [ -z "$ORIGIN_IP" ]; then
    echo "destino: $TARGET a través de Cloudflare"
    return
  fi
  local host="${TARGET#*://}"
  host="${host%%[/:]*}"
  mkdir -p "$OBS_DIR"
  cat > "$OBS_DIR/k6-origin.yml" <<EOF
services:
  k6:
    extra_hosts:
      - "$host:$ORIGIN_IP"
EOF
  export COMPOSE_FILE="compose.yaml:$OBS_DIR/k6-origin.yml"
  echo "destino: $TARGET directo a la VPS ($host → $ORIGIN_IP, sin Cloudflare)"
}

# El servicio k6 de compose fija STATUS_URL, API_URL y AUTH_URL al stack local: hay que
# pasarlas con -e, BASE_URL sola no basta.
run() {
  LT_STATUS_TENANTS=5 LT_STATUS_MONITORS=5 just loadtest status-page \
    -e STATUS_URL="$TARGET" -e API_URL="$TARGET" -e AUTH_URL="$TARGET" "$@"
}

sostenida() {
  echo "== Carga sostenida: 30 s de rampa y $DURATION a $RATE req/s contra $TARGET"
  run -e RATE="$RATE" -e DURATION="$DURATION" || true
}

pico() {
  echo "== Pico: 1 min a $SPIKE_BASE req/s, 1 min a $SPIKE_PEAK, 2 min a $SPIKE_BASE contra $TARGET"
  run -e PROFILE=spike -e SPIKE_BASE="$SPIKE_BASE" -e SPIKE_PEAK="$SPIKE_PEAK" || true
}

escalones() {
  echo "== Escalones de ${STEP_S} s a $RATES req/s contra $TARGET"
  run -e PROFILE=stress -e RATES="$RATES" -e STEP_S="$STEP_S" || true
}

# Segundos de la caché de páginas en la VPS: recrea status-bff con TAUT_STATUS__CACHE_TTL_SECS.
# Un `docker compose up -d` posterior sin la variable la deja en 30, el valor por defecto.
cache() {
  local ttl="$1"
  [[ "$ttl" =~ ^[0-9]+$ ]] || usage
  local out
  # shellcheck disable=SC2029 # $ttl ya se validó: se expande a propósito en el Mac.
  if ! out=$(ssh "$VPS_EDGE" "cd /opt/taut && STATUS_CACHE_TTL=$ttl docker compose up -d --wait status-bff" 2>&1); then
    echo "$out" >&2
    exit 1
  fi
  echo "caché de status-bff en $VPS_EDGE: ${ttl} s ($([ "$ttl" -eq 0 ] && echo apagada || echo encendida))"
}

# Clave de Turnstile de auth en la VPS. Los logins de k6 no pueden resolver el captcha: `prueba`
# recrea auth con la clave de prueba de Cloudflare, que acepta el token falso que envía k6
# (loadtest/lib/config.js), y `real` vuelve a TURNSTILE_SECRET del .env. Un `docker compose up -d`
# posterior sin la variable también vuelve a la real.
TURNSTILE_TEST_SECRET=1x0000000000000000000000000000000AA
captcha() {
  local secret
  case "$1" in
    prueba) secret="$TURNSTILE_TEST_SECRET" ;;
    real) secret="" ;;
    *) usage ;;
  esac
  local out
  # shellcheck disable=SC2029 # $secret es la clave pública de prueba de Cloudflare o vacía.
  if ! out=$(ssh "$VPS_EDGE" "cd /opt/taut && TURNSTILE_TEST_SECRET=$secret docker compose up -d --wait auth" 2>&1); then
    echo "$out" >&2
    exit 1
  fi
  echo "captcha de auth en $VPS_EDGE: clave $1"
}

# psql en el contenedor de postgres del nodo de datos, leyendo el SQL por la entrada estándar.
vps_psql() {
  ssh "$VPS_DATA" "cd /opt/taut && docker compose exec -T postgres psql -U taut -d taut -q -v ON_ERROR_STOP=1 $*"
}

mixta_sembrar() {
  echo "== Semilla mixta en la VPS: $LT_MIXED_TENANTS tenants x $LT_MIXED_MONITORS monitores a 60 s contra $MIXED_ECHO_URL"
  cat loadtest/seed/mixed-clean.sql loadtest/seed/mixed.sql | vps_psql \
    -v mixed_tenants="$LT_MIXED_TENANTS" -v mixed_monitors="$LT_MIXED_MONITORS" \
    -v mixed_days="$LT_MIXED_DAYS" -v "echo_url='$MIXED_ECHO_URL'" -f -
  vps_psql -f - < loadtest/seed/refresh.sql
}

mixta_limpiar() {
  vps_psql -f - < loadtest/seed/mixed-clean.sql
  echo "tenants lt-m-* borrados de la VPS"
}

# CPU y memoria de cada contenedor cada 10 s mientras corre la prueba: Prometheus no tiene
# métricas del host de las VPS. Cuando hay 2 nodos muestrea ambos con prefijo [edge] y [data].
STATS_PIDS=()
stop_stats() {
  for pid in "${STATS_PIDS[@]:-}"; do
    [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
  done
}
sample_stats() {
  local out="$1"
  : > "$out"
  ssh "$VPS_EDGE" 'while :; do ts=$(date -u +%FT%TZ); docker stats --no-stream --format "{{.Name}} {{.CPUPerc}} {{.MemUsage}}" | sed "s/^/[edge] $ts /"; sleep 10; done' \
    >> "$out" 2>&1 &
  STATS_PIDS+=("$!")
  if [ "$VPS_DATA" != "$VPS_EDGE" ]; then
    ssh "$VPS_DATA" 'while :; do ts=$(date -u +%FT%TZ); docker stats --no-stream --format "{{.Name}} {{.CPUPerc}} {{.MemUsage}}" | sed "s/^/[data] $ts /"; sleep 10; done' \
      >> "$out" 2>&1 &
    STATS_PIDS+=("$!")
  fi
  trap 'stop_stats' EXIT
}

mixta() {
  echo "== Mixta: escalones de ${STEP_MIXED:-180} s a ${SCALES}x usuarios contra $TARGET"
  mkdir -p loadtest/results
  local stats
  stats="loadtest/results/vps-stats-$(date -u +%Y%m%dT%H%M%SZ)-mixed.txt"
  sample_stats "$stats"
  # La mixta hace logins: auth acepta el token de k6 mientras dura y vuelve a la clave real al salir.
  captcha prueba
  trap 'stop_stats; captcha real' EXIT
  # shellcheck disable=SC2086 # MIXED_ARGS lleva varias opciones de k6 a propósito.
  LT_STATUS_TENANTS=5 LT_STATUS_MONITORS=5 just loadtest mixed \
    -e STATUS_URL="$TARGET" -e API_URL="$TARGET" -e AUTH_URL="$TARGET" \
    -e SCALES="$SCALES" -e STEP_S="${STEP_MIXED:-180}" -e LT_MIXED_TENANTS="$LT_MIXED_TENANTS" \
    ${MIXED_ARGS:-} || true
  echo "CPU y memoria de la VPS en $stats"
}

case "${1:-}" in
  cache) [ $# -eq 2 ] || usage; cache "$2"; exit 0 ;;
  captcha) [ $# -eq 2 ] || usage; captcha "$2"; exit 0 ;;
  mixta-sembrar) [ $# -eq 1 ] || usage; mixta_sembrar; exit 0 ;;
  mixta-limpiar) [ $# -eq 1 ] || usage; mixta_limpiar; exit 0 ;;
  sostenida | pico | ambas | escalones | preparar | mixta) [ $# -eq 1 ] || usage ;;
  *) usage ;;
esac

curl -fs -o /dev/null --max-time 10 "$TARGET/s/lt-s-01" \
  || { echo "$TARGET/s/lt-s-01 no responde: ¿falta la semilla en la VPS?" >&2; exit 1; }
tunnel
observability
origin

case "$1" in
  preparar) echo "Listo: elige el testid en Grafana cuando corras una prueba" ;;
  sostenida) sostenida ;;
  pico) pico ;;
  escalones) escalones ;;
  mixta) mixta ;;
  ambas)
    sostenida
    echo "Esperando 30 s a que la VPS se recupere..."
    sleep 30
    pico
    ;;
esac
