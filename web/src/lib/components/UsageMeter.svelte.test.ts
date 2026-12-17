import { describe, expect, it } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';
import UsageMeter from '#lib/components/UsageMeter.svelte';
import { expectAccessible } from '#lib/test/axe.js';

describe('UsageMeter', () => {
  it('renders counts, progressbar semantics, and threshold label accessibly', async () => {
    await render(UsageMeter, { label: 'Monitores', used: 9, limit: 10 });
    await expect.element(page.getByText('Monitores')).toBeVisible();
    await expect.element(page.getByText('9 / 10')).toBeVisible();
    await expect.element(page.getByText('Cerca del límite')).toBeVisible();
    const bar = page.getByRole('progressbar', { name: 'Monitores' });
    await expect.element(bar).toHaveAttribute('aria-valuenow', '9');
    await expect.element(bar).toHaveAttribute('aria-valuemax', '10');
    await expectAccessible();
  });
});
