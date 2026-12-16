#!/usr/bin/env bash
# Reglas idempotentes en la cadena DOCKER-USER de iptables para aislar los puertos internos
# entre las dos VPS de Taut (Docker publica puertos en FORWARD/DOCKER y salta INPUT).
#
# Uso (como root o con sudo):
#   sudo ./firewall.sh edge <DATA_PRIVATE_IP> [IFACE]
#   sudo ./firewall.sh data <EDGE_PRIVATE_IP> [IFACE]
#
# Nota: usa `conntrack --ctorigdstport` porque PREROUTING ya hizo DNAT al puerto del contenedor
# antes de entrar en DOCKER-USER (por ejemplo 9101 -> 8080 en los workers).
set -euo pipefail

ROLE="${1:-}"
PEER_IP="${2:-}"
IFACE="${3:-ens3}"

if [[ ! "$ROLE" =~ ^(edge|data)$ ]] || [[ ! "$PEER_IP" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "Uso: sudo $0 <edge|data> <PEER_PRIVATE_IP> [IFACE]" >&2
  exit 1
fi

# Asegura que DOCKER-USER exista (Docker la crea al arrancar).
iptables -N DOCKER-USER 2>/dev/null || true
iptables -F DOCKER-USER

# Tráfico de vuelta de conexiones salientes de los contenedores (checker, notifier, auth).
iptables -A DOCKER-USER -i "$IFACE" -m conntrack --ctstate ESTABLISHED,RELATED -j RETURN

allow_peer_port() {
  local port="$1"
  iptables -A DOCKER-USER -i "$IFACE" -p tcp -m conntrack --ctorigdstport "$port" \
    -s "${PEER_IP}/32" -j RETURN
  iptables -A DOCKER-USER -i "$IFACE" -p tcp -m conntrack --ctorigdstport "$port" -j DROP
}

case "$ROLE" in
  edge)
    # Solo el nodo Data (scheduler) puede conectar a Redis (6379).
    allow_peer_port 6379
    ;;
  data)
    # Solo el nodo Edge puede conectar a PostgreSQL, NATS y métricas de workers.
    allow_peer_port 5432
    allow_peer_port 4222
    allow_peer_port 9101:9104
    ;;
esac

iptables -A DOCKER-USER -j RETURN

echo "DOCKER-USER configurado para rol=$ROLE peer=${PEER_IP}/32 iface=$IFACE"
iptables -L DOCKER-USER -n -v --line-numbers
