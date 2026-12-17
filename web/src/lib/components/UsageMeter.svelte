<script lang="ts">
  import Badge from '#lib/components/Badge.svelte';
  import { usageMeter } from '#lib/plans.js';

  interface Props {
    label: string;
    used: number;
    limit: number;
  }

  let { label, used, limit }: Props = $props();

  const meter = $derived(usageMeter(used, limit));

  const fillClass = $derived(
    meter.tone === 'danger' ? 'bg-danger' : meter.tone === 'warning' ? 'bg-warning' : 'bg-brand',
  );
</script>

<div class="space-y-1.5">
  <div class="flex items-baseline justify-between gap-2 text-sm">
    <span class="font-medium text-default">{label}</span>
    <span class="flex items-center gap-2">
      {#if meter.statusLabel}
        <Badge tone={meter.tone === 'danger' ? 'danger' : 'warning'}>{meter.statusLabel}</Badge>
      {/if}
      <span class="text-subtle tabular-nums">
        {used.toLocaleString('es')} / {limit.toLocaleString('es')}
      </span>
    </span>
  </div>
  <div
    class="h-2 w-full overflow-hidden rounded-full bg-fill"
    role="progressbar"
    aria-label={label}
    aria-valuenow={used}
    aria-valuemin={0}
    aria-valuemax={limit}
  >
    <div class={['h-full rounded-full', fillClass]} style:width="{meter.percent}%"></div>
  </div>
</div>
