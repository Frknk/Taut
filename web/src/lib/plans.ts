// Commercial plan presentation metadata and quota meter calculations.

import type { Plan, PlanLimits, SubscriptionStatus } from './types.js';
import type { Tone } from './ui.js';

export interface PublicPlanSummary {
  plan: Plan;
  name: string;
  monthly_price_usd_cents: number;
  tagline: string;
  limits: PlanLimits;
  highlighted?: boolean;
}

export const PLAN_TAGLINES: Record<Plan, string> = {
  free: 'Para proyectos personales y pruebas iniciales.',
  pro: 'Para equipos en producción que necesitan más capacidad.',
  business: 'Para organizaciones con decenas de servicios críticos.',
};

export const PUBLIC_PLANS: PublicPlanSummary[] = [
  {
    plan: 'free',
    name: 'Free',
    monthly_price_usd_cents: 0,
    tagline: PLAN_TAGLINES.free,
    limits: {
      monitors: 10,
      heartbeats: 10,
      api_keys: 20,
      api_key_requests_per_minute: 60,
      panel_requests_per_minute: 600,
    },
  },
  {
    plan: 'pro',
    name: 'Pro',
    monthly_price_usd_cents: 1_900,
    tagline: PLAN_TAGLINES.pro,
    highlighted: true,
    limits: {
      monitors: 50,
      heartbeats: 50,
      api_keys: 20,
      api_key_requests_per_minute: 300,
      panel_requests_per_minute: 1_200,
    },
  },
  {
    plan: 'business',
    name: 'Business',
    monthly_price_usd_cents: 4_900,
    tagline: PLAN_TAGLINES.business,
    limits: {
      monitors: 200,
      heartbeats: 200,
      api_keys: 50,
      api_key_requests_per_minute: 600,
      panel_requests_per_minute: 3_000,
    },
  },
];

/** Stripe Test Mode card documented for sandbox checkout. */
export const STRIPE_TEST_CARD = '4242 4242 4242 4242';

export const SUBSCRIPTION_STATUS_LABELS: Record<SubscriptionStatus, string> = {
  active: 'Activa',
  trialing: 'En prueba',
  past_due: 'Pago pendiente',
  canceled: 'Cancelada',
  incomplete: 'Pendiente',
};

export const SUBSCRIPTION_STATUS_TONES: Record<SubscriptionStatus, Tone> = {
  active: 'success',
  trialing: 'info',
  past_due: 'danger',
  canceled: 'neutral',
  incomplete: 'outline',
};

/** `Gratis` or `$19/mes` / `$49/mes`. */
export function formatMonthlyPrice(cents: number): string {
  if (cents <= 0) return 'Gratis';
  const dollars = cents / 100;
  const formatted = Number.isInteger(dollars)
    ? dollars.toString()
    : dollars.toLocaleString('es', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
  return `$${formatted}/mes`;
}

export interface UsageMeterState {
  percent: number;
  tone: 'neutral' | 'warning' | 'danger';
  statusLabel: string | null;
}

/** Progress and threshold warning for one resource quota (`warning` >= 80%, `danger` >= 100%). */
export function usageMeter(used: number, limit: number): UsageMeterState {
  if (limit <= 0) {
    return { percent: 100, tone: 'danger', statusLabel: 'Sin cuota' };
  }
  const ratio = used / limit;
  const percent = Math.max(0, Math.min(100, Math.round(ratio * 100)));
  if (used >= limit) {
    return {
      percent,
      tone: 'danger',
      statusLabel: used > limit ? 'Sobre la cuota' : 'Límite alcanzado',
    };
  }
  if (ratio >= 0.8) {
    return { percent, tone: 'warning', statusLabel: 'Cerca del límite' };
  }
  return { percent, tone: 'neutral', statusLabel: null };
}
