import { afterEach, describe, expect, it, vi } from 'vitest';

import {
  ApiError,
  BILLING_URL,
  billingRequest,
  configureAuth,
  describeError,
  describeWait,
} from './api';

describe('describeError', () => {
  it('explains the session and membership codes', () => {
    expect(describeError(new ApiError(401, 'unauthorized', 'x'))).toContain('sesión');
    expect(describeError(new ApiError(403, 'not_a_member', 'x'))).toContain('organización');
    expect(describeError(new ApiError(403, 'email_unverified', 'x'))).toContain('Confirma');
    expect(describeError(new ApiError(403, 'reauth_required', 'x'))).toContain('contraseña');
    expect(describeError(new ApiError(403, 'captcha_failed', 'x'))).toContain('persona');
    expect(describeError(new ApiError(403, 'paid_plan_limit_reached', 'x'))).toContain(
      'cupo máximo',
    );
    expect(describeError(new ApiError(403, 'forbidden', 'owner role required'))).toContain(
      'owner role required',
    );
  });

  it('tells how long to wait after too many attempts', () => {
    expect(describeError(new ApiError(429, 'too_many_requests', 'x', 840))).toContain('14 min');
    expect(describeError(new ApiError(429, 'too_many_requests', 'x'))).toContain('unos minutos');
  });

  it('falls back for unknown failures', () => {
    expect(describeError(new Error('boom'))).toBe('Ocurrió un error inesperado.');
    expect(describeError(new ApiError(0, 'network', 'x'))).toContain('conectar');
  });
});

describe('describeWait', () => {
  it('uses seconds under a minute and rounds minutes up', () => {
    expect(describeWait(45)).toBe('45 s');
    expect(describeWait(60)).toBe('1 min');
    expect(describeWait(61)).toBe('2 min');
  });
});

describe('billingRequest', () => {
  afterEach(() => {
    configureAuth(null);
    vi.unstubAllGlobals();
  });

  it('calls BILLING_URL with bearer + tenant header and retries after reauth_required', async () => {
    let token = 'stale-jwt';
    const reauth = vi.fn(async () => {
      token = 'fresh-jwt';
      return true;
    });
    configureAuth({
      getToken: () => token,
      refresh: async () => false,
      onSignedOut: () => {},
      onNotMember: () => {},
      reauth,
    });

    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({ error: { code: 'reauth_required', message: 'confirm password' } }),
          { status: 403, headers: { 'content-type': 'application/json' } },
        ),
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ url: 'https://checkout.stripe.test/1' }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        }),
      );
    vi.stubGlobal('fetch', fetchMock);

    const res = await billingRequest<{ url: string }>('POST', '/v1/billing/checkout', {
      tenant: 't-1',
      body: { plan: 'pro' },
    });

    expect(res.url).toBe('https://checkout.stripe.test/1');
    expect(reauth).toHaveBeenCalledTimes(1);
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(fetchMock.mock.calls[0]?.[0]).toBe(`${BILLING_URL}/v1/billing/checkout`);
    expect(fetchMock.mock.calls[1]?.[1]).toMatchObject({
      headers: expect.objectContaining({
        authorization: 'Bearer fresh-jwt',
        'x-tenant-id': 't-1',
      }),
    });
  });
});
