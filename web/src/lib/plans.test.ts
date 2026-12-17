import { describe, expect, it } from 'vitest';

import { PUBLIC_PLANS, formatMonthlyPrice, usageMeter } from './plans';

describe('formatMonthlyPrice', () => {
  it('formats free and paid monthly prices in Spanish', () => {
    expect(formatMonthlyPrice(0)).toBe('Gratis');
    expect(formatMonthlyPrice(1900)).toBe('$19/mes');
    expect(formatMonthlyPrice(4900)).toBe('$49/mes');
  });
});

describe('usageMeter', () => {
  it('returns neutral below 80%, warning from 80% and danger at or above 100%', () => {
    expect(usageMeter(2, 10)).toEqual({ percent: 20, tone: 'neutral', statusLabel: null });
    expect(usageMeter(8, 10)).toEqual({
      percent: 80,
      tone: 'warning',
      statusLabel: 'Cerca del límite',
    });
    expect(usageMeter(10, 10)).toEqual({
      percent: 100,
      tone: 'danger',
      statusLabel: 'Límite alcanzado',
    });
    expect(usageMeter(15, 10)).toEqual({
      percent: 100,
      tone: 'danger',
      statusLabel: 'Sobre la cuota',
    });
  });
});

describe('PUBLIC_PLANS', () => {
  it('covers all three plans in ascending quota order', () => {
    expect(PUBLIC_PLANS.map((p) => p.plan)).toEqual(['free', 'pro', 'business']);
    expect(PUBLIC_PLANS[1]?.limits.monitors).toBeGreaterThan(PUBLIC_PLANS[0]!.limits.monitors);
    expect(PUBLIC_PLANS[2]?.limits.monitors).toBeGreaterThan(PUBLIC_PLANS[1]!.limits.monitors);
  });
});
