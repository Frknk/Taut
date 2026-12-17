<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { page } from '$app/state';
  import ArrowUpRightIcon from 'phosphor-svelte/lib/ArrowUpRightIcon';
  import CheckIcon from 'phosphor-svelte/lib/CheckIcon';
  import CopyIcon from 'phosphor-svelte/lib/CopyIcon';

  import Badge from '#lib/components/Badge.svelte';
  import Banner from '#lib/components/Banner.svelte';
  import Button from '#lib/components/Button.svelte';
  import CopyLabel from '#lib/components/CopyLabel.svelte';
  import LayerCard from '#lib/components/LayerCard.svelte';
  import UsageMeter from '#lib/components/UsageMeter.svelte';
  import { billingRequest, describeError } from '#lib/api.js';
  import { PLAN_LABELS, formatDateTime, perMinute } from '#lib/format.js';
  import {
    PLAN_TAGLINES,
    STRIPE_TEST_CARD,
    SUBSCRIPTION_STATUS_LABELS,
    SUBSCRIPTION_STATUS_TONES,
    formatMonthlyPrice,
  } from '#lib/plans.js';
  import { selectedTenant } from '#lib/tenant.svelte.js';
  import type { BillingOverview, BillingRedirect, Plan } from '#lib/types.js';

  const current = $derived(selectedTenant.current);
  const tenantId = $derived(current?.id ?? '');
  const isOwner = $derived(selectedTenant.isOwner);

  let overview = $state<BillingOverview | null>(null);
  let loaded = $state(false);
  let error = $state('');
  let notice = $state('');
  let infoNotice = $state('');
  let busy = $state<'pro' | 'business' | 'portal' | null>(null);
  let copiedCard = $state(false);

  async function fetchOverview(): Promise<BillingOverview> {
    return billingRequest<BillingOverview>('GET', '/v1/billing', { tenant: tenantId });
  }

  async function load() {
    if (!tenantId) return;
    try {
      overview = await fetchOverview();
      error = '';
    } catch (err) {
      error = describeError(err);
    } finally {
      loaded = true;
    }
  }

  async function syncAfterReturn(previousPlan: Plan | undefined) {
    // Wait briefly for the Stripe webhook to land if the browser came back right away.
    for (let attempt = 0; attempt < 5; attempt++) {
      await selectedTenant.refresh().catch(() => undefined);
      await load();
      if (overview && previousPlan && overview.plan !== previousPlan) break;
      if (attempt < 4) {
        await new Promise((done) => setTimeout(done, 1_000));
      }
    }
  }

  onMount(async () => {
    const checkoutParam = page.url.searchParams.get('checkout');
    const portalParam = page.url.searchParams.get('portal');
    const prevPlan = selectedTenant.details?.plan;

    if (checkoutParam || portalParam) {
      await goto(resolve('/(app)/settings/billing'), { replaceState: true });
    }

    if (checkoutParam === 'success') {
      notice = 'Pago completado en Stripe. Sincronizando tu plan…';
      await syncAfterReturn(prevPlan);
      notice = 'Plan actualizado correctamente.';
    } else if (checkoutParam === 'canceled') {
      infoNotice = 'Cancelaste el pago en Stripe. Tu plan sigue igual.';
      await load();
    } else if (portalParam === 'return') {
      await syncAfterReturn(prevPlan);
    } else {
      await load();
    }
  });

  async function startCheckout(plan: Plan) {
    if (!tenantId) return;
    busy = plan === 'pro' ? 'pro' : 'business';
    error = '';
    notice = '';
    try {
      const res = await billingRequest<BillingRedirect>('POST', '/v1/billing/checkout', {
        tenant: tenantId,
        body: { plan },
      });
      window.location.assign(res.url);
    } catch (err) {
      error = describeError(err);
      busy = null;
    }
  }

  async function openPortal() {
    if (!tenantId) return;
    busy = 'portal';
    error = '';
    notice = '';
    try {
      const res = await billingRequest<BillingRedirect>('POST', '/v1/billing/portal', {
        tenant: tenantId,
      });
      window.location.assign(res.url);
    } catch (err) {
      error = describeError(err);
      busy = null;
    }
  }

  async function copyTestCard() {
    try {
      await navigator.clipboard.writeText(STRIPE_TEST_CARD.replaceAll(' ', ''));
      copiedCard = true;
      setTimeout(() => (copiedCard = false), 2_000);
    } catch {
      // Clipboard unavailable in this context.
    }
  }

  const sub = $derived(overview?.subscription ?? null);
  const hasActiveStripeSub = $derived(
    Boolean(
      sub?.has_subscription &&
      (sub.status === 'active' || sub.status === 'trialing' || sub.status === 'past_due'),
    ),
  );
</script>

<svelte:head>
  <title>Facturación · Taut</title>
</svelte:head>

{#if error}<Banner tone="danger">{error}</Banner>{/if}
{#if notice}<Banner tone="success">{notice}</Banner>{/if}
{#if infoNotice}<Banner tone="info">{infoNotice}</Banner>{/if}

{#if !loaded}
  <p class="text-sm text-subtle" role="status">Cargando facturación…</p>
{:else if overview}
  {#if !overview.billing_enabled}
    <Banner tone="info">
      La integración con Stripe no está configurada en este entorno. Puedes revisar tus cuotas y uso
      actual; para cambiar de plan en local usa <code class="font-mono text-[0.9em]"
        >just tenant-plan</code
      >.
    </Banner>
  {:else if overview.test_mode}
    <Banner tone="info">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <p>
          <span class="font-medium text-strong">Modo prueba (Stripe Test Mode):</span> no se
          realizan cobros reales. Usa la tarjeta de prueba
          <code class="font-mono text-[0.9em] text-strong">{STRIPE_TEST_CARD}</code> con cualquier fecha
          futura y cualquier CVC.
        </p>
        <Button size="sm" variant="secondary" onclick={copyTestCard}>
          <CopyIcon size={14} aria-hidden="true" />
          <CopyLabel copied={copiedCard} label="Copiar tarjeta" done="Copiada" />
        </Button>
      </div>
    </Banner>
  {/if}

  {#if sub?.status === 'past_due'}
    <Banner tone="danger">
      No pudimos procesar el último pago de la suscripción. Tus cuotas siguen activas mientras
      Stripe reintenta; actualiza el método de pago en el portal de Stripe.
    </Banner>
  {:else if sub?.cancel_at_period_end && sub.current_period_end}
    <Banner tone="warning">
      Tu suscripción se cancelará el {formatDateTime(sub.current_period_end)}. Hasta esa fecha
      conservas las cuotas del plan {PLAN_LABELS[overview.plan]}.
    </Banner>
  {/if}

  <LayerCard title="Plan y uso actual">
    {#snippet actions()}
      {#if isOwner && overview?.billing_enabled && sub?.has_customer}
        <Button size="sm" variant="secondary" onclick={openPortal} disabled={busy !== null}>
          {busy === 'portal' ? 'Abriendo portal…' : 'Gestionar suscripción'}
          <ArrowUpRightIcon size={14} aria-hidden="true" />
        </Button>
      {/if}
    {/snippet}

    <div class="flex flex-wrap items-center justify-between gap-4 border-b border-hairline pb-4">
      <div class="flex flex-wrap items-center gap-2.5">
        <span class="text-lg font-semibold text-strong">{PLAN_LABELS[overview.plan]}</span>
        {#if sub}
          <Badge tone={SUBSCRIPTION_STATUS_TONES[sub.status]}>
            {SUBSCRIPTION_STATUS_LABELS[sub.status]}
          </Badge>
        {:else}
          <Badge tone="neutral">Sin suscripción</Badge>
        {/if}
      </div>
      {#if sub?.current_period_end}
        <p class="text-sm text-subtle">
          {sub.cancel_at_period_end ? 'Finaliza el' : 'Próxima renovación:'}
          <span class="font-medium text-default">{formatDateTime(sub.current_period_end)}</span>
        </p>
      {/if}
    </div>

    <div class="mt-4 grid gap-4 sm:grid-cols-3">
      <UsageMeter
        label="Monitores"
        used={overview.usage.monitors}
        limit={overview.limits.monitors}
      />
      <UsageMeter
        label="Heartbeats"
        used={overview.usage.heartbeats}
        limit={overview.limits.heartbeats}
      />
      <UsageMeter
        label="API keys activas"
        used={overview.usage.api_keys}
        limit={overview.limits.api_keys}
      />
    </div>

    <dl class="mt-4 grid gap-3 border-t border-hairline pt-4 text-sm sm:grid-cols-2">
      <div>
        <dt class="text-subtle">Peticiones del panel</dt>
        <dd class="font-medium text-default tabular-nums">
          {perMinute(overview.limits.panel_requests_per_minute)}
        </dd>
      </div>
      <div>
        <dt class="text-subtle">Peticiones con API key</dt>
        <dd class="font-medium text-default tabular-nums">
          {perMinute(overview.limits.api_key_requests_per_minute)}
        </dd>
      </div>
    </dl>
  </LayerCard>

  <LayerCard title="Planes disponibles">
    {#if !isOwner}
      <p class="mb-4 text-sm text-subtle">
        Solo los propietarios de la organización pueden cambiar de plan o abrir el portal de pago.
      </p>
    {/if}

    <div class="grid gap-4 lg:grid-cols-3">
      {#each overview.plans as entry (entry.plan)}
        {@const isCurrent = overview.plan === entry.plan}
        <div
          class={[
            'flex flex-col justify-between rounded-lg px-5 py-4 ring',
            isCurrent ? 'bg-elevated ring-brand' : 'bg-base ring-hairline',
          ]}
        >
          <div>
            <div class="flex items-center justify-between gap-2">
              <h3 class="text-base font-semibold text-strong">{PLAN_LABELS[entry.plan]}</h3>
              {#if isCurrent}
                <Badge tone="inverted">Actual</Badge>
              {/if}
            </div>
            <p class="mt-1 text-2xl font-semibold text-strong tabular-nums">
              {formatMonthlyPrice(entry.monthly_price_usd_cents)}
            </p>
            <p class="mt-1 text-sm text-subtle">{PLAN_TAGLINES[entry.plan]}</p>

            <ul class="mt-4 space-y-2 text-sm text-default">
              <li class="flex items-start gap-2">
                <span class="flex h-lh shrink-0 items-center text-success">
                  <CheckIcon size={14} aria-hidden="true" />
                </span>
                <span>{entry.limits.monitors} monitores HTTP, keyword o TCP</span>
              </li>
              <li class="flex items-start gap-2">
                <span class="flex h-lh shrink-0 items-center text-success">
                  <CheckIcon size={14} aria-hidden="true" />
                </span>
                <span>{entry.limits.heartbeats} monitores heartbeat</span>
              </li>
              <li class="flex items-start gap-2">
                <span class="flex h-lh shrink-0 items-center text-success">
                  <CheckIcon size={14} aria-hidden="true" />
                </span>
                <span>{entry.limits.api_keys} API keys activas</span>
              </li>
              <li class="flex items-start gap-2">
                <span class="flex h-lh shrink-0 items-center text-success">
                  <CheckIcon size={14} aria-hidden="true" />
                </span>
                <span>{perMinute(entry.limits.panel_requests_per_minute)} en el panel</span>
              </li>
              <li class="flex items-start gap-2">
                <span class="flex h-lh shrink-0 items-center text-success">
                  <CheckIcon size={14} aria-hidden="true" />
                </span>
                <span>{perMinute(entry.limits.api_key_requests_per_minute)} por API key</span>
              </li>
            </ul>
          </div>

          <div class="mt-5 pt-2">
            {#if isCurrent}
              <Button class="w-full" variant="secondary" disabled>Plan actual</Button>
            {:else if !isOwner}
              <Button class="w-full" variant="outline" disabled>Solo propietarios</Button>
            {:else if !overview.billing_enabled}
              <Button class="w-full" variant="outline" disabled>Stripe no configurado</Button>
            {:else if hasActiveStripeSub}
              <Button
                class="w-full"
                variant={entry.plan === 'free' ? 'outline' : 'secondary'}
                onclick={openPortal}
                disabled={busy !== null}
              >
                {entry.plan === 'free' ? 'Cancelar en el portal' : 'Cambiar en el portal'}
                <ArrowUpRightIcon size={14} aria-hidden="true" />
              </Button>
            {:else if entry.checkout_available}
              <Button
                class="w-full"
                variant="primary"
                onclick={() => startCheckout(entry.plan)}
                disabled={busy !== null}
              >
                {busy === entry.plan ? 'Abriendo Stripe…' : `Pasar a ${PLAN_LABELS[entry.plan]}`}
                <ArrowUpRightIcon size={14} aria-hidden="true" />
              </Button>
            {:else}
              <Button class="w-full" variant="outline" disabled>Plan base</Button>
            {/if}
          </div>
        </div>
      {/each}
    </div>
  </LayerCard>
{/if}
