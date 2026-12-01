# ADR 0015: Cloudflare como proxy delante de la VPS

- **Estado:** Aceptado
- **Fecha:** 2026-12-01

## Contexto

Desde el 20-10-2026 Taut corre en una VPS de OCI (https://taut.lat). Cloudflare ya era el DNS del
dominio, pero con el registro A en "DNS only": los navegadores llegaban directo a Caddy, que
termina TLS con Let's Encrypt, sirve el panel estático y reparte por ruta (`/v1/auth/*` y
`/.well-known/jwks.json` a auth, `/v1/*` y `/h/*` a la api, `/s/*` a status-bff). La VPS tiene 1 GB
de RAM y la mitad de sus peticiones en una visita nueva son archivos del panel que nunca cambian.

## Decisión

Activar el proxy de Cloudflare (registro A en "Proxied") sin mover nada de la VPS. Cloudflare
cachea solo lo que cachea por defecto (archivos estáticos por extensión); HTML, JSON y la API pasan
siempre al origen.

### La IP del cliente

Los servicios toman la **primera** entrada de `X-Forwarded-For` (`TAUT_HTTP__TRUST_PROXY=true`,
`crates/http/src/layers.rs`), y con ella auth limita logins, registros y recuperaciones por IP.
Detrás de Cloudflare hay dos maneras de romperlo:

- si Caddy no confía en Cloudflare, el par de cada conexión es una IP de Cloudflare y todos los
  visitantes que entran por el mismo borde comparten los límites;
- si Caddy solo confía en Cloudflare, conserva el `X-Forwarded-For` que manda el cliente y
  Cloudflare agrega la IP real al final: la primera entrada la elige el atacante.

Caddy confía únicamente en los rangos publicados de Cloudflare, lee `CF-Connecting-IP` (que
Cloudflare siempre sobrescribe) y reescribe `X-Forwarded-For` con un solo valor:

```caddy
{
	servers {
		trusted_proxies static <https://www.cloudflare.com/ips-v4 y /ips-v6>
		client_ip_headers CF-Connecting-IP
	}
}

(upstream) {
	header_up X-Forwarded-For {client_ip}
}
```

Cada `reverse_proxy` hace `import upstream`. Una petición que llega directo a la VPS (sin pasar
por Cloudflare) usa la IP de su conexión, así que tampoco puede inventarse una. No cambia código.

### Ajustes de la zona

- **SSL/TLS Full (strict)**: Cloudflare valida el certificado de Caddy. En Flexible, la redirección
  HTTP→HTTPS de Caddy entraría en bucle.
- **Always Use HTTPS apagado**: Caddy ya redirige, y así las peticiones HTTP de Let's Encrypt a
  `/.well-known/acme-challenge/` llegan al origen para renovar el certificado.
- **TLS mínimo 1.2** y **Browser Cache TTL "Respect Existing Headers"**: el navegador obedece el
  `Cache-Control` de cada servicio (`immutable` en `/_app/immutable/*`, 30 s en `/s/*`).
- **Bot Fight Mode y Rocket Loader apagados**: el primero desafiaría a los heartbeats (`curl` desde
  un cron), a las API keys y a k6; el segundo reescribe los scripts del SPA.
- Los registros de correo (SPF, DKIM, DMARC) siguen en "DNS only" ([ADR 0014](0014-correo-oci-email-delivery.md)).

## Alternativas consideradas

- **Panel en Cloudflare Pages y la API en un subdominio**: saca los estáticos de la VPS del todo,
  pero obliga a separar dominios, tocar CORS, `PUBLIC_*_URL` y el despliegue del panel. El proxy da
  casi todo el beneficio sin cambiar la topología.
- **Cachear `/s/*` en el borde** con una regla de 30 s: casi toda la carga de la página de estado
  se quedaría en Cloudflare, pero status-bff ya la cachea (comprimida, con copia en memoria) y las
  pruebas de carga dejarían de medir el servicio.
- **Certificado de origen de Cloudflare** en vez de Let's Encrypt: dura 15 años y no depende del
  reto HTTP, pero solo lo aceptan los clientes que pasan por Cloudflare, y las pruebas de carga
  entran directo a la VPS.

## Consecuencias

- Los archivos de `/_app/immutable/*` salen del borde (`cf-cache-status: HIT`); el HTML y la API
  quedan `DYNAMIC`.
- Las peticiones dinámicas tardan más: en la medición del 01-12-2026 el borde asignado en el plan
  gratis fue Río de Janeiro (GIG) y la página de estado pasó de ~0,30 s a ~0,56 s con `curl`. A cambio, la VPS
  recibe menos peticiones y tiene la protección DDoS de Cloudflare.
- La VPS sigue aceptando conexiones directas (su IP estuvo meses en el DNS público, ocultarla gana
  poco). `loadtest/vps-demo.sh` las usa para medir el origen (`ORIGIN_IP`). Cerrar el 80 y el 443
  a todo lo que no sea Cloudflare queda como mejora si hace falta.
- Los rangos de Cloudflare están copiados en el Caddyfile de la VPS: si Cloudflare publica uno
  nuevo, hay que agregarlo, o las peticiones que entren por él compartirán límites por IP.
