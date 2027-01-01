import { describe, expect, it } from 'vitest';
import { signInUrl } from './authToken';
import { loginErrorText } from './loginError';

const CODES = ['invalid_state', 'idp_error', 'unavailable', 'no_access', 'identity_conflict'];

describe('login errors', () => {
  it('has a text for every code and a general one for the rest', () => {
    const general = loginErrorText('failed');
    expect(general).toContain('did not work');
    expect(new Set(CODES.map(loginErrorText)).size).toBe(CODES.length);
    for (const c of CODES) expect(loginErrorText(c)).not.toBe(general);
    for (const c of ['', 'constructor', '__proto__', 'Call 555-0100']) expect(loginErrorText(c)).toBe(general);
    expect(loginErrorText(null)).toBeNull();
  });

  it('does not tell why a user name is refused', () => {
    expect(loginErrorText('identity_conflict')).not.toMatch(/another|other|belongs|taken|exists|already|subject|identity/i);
  });

  it('moves the code from the return path to the sign-in page', () => {
    const from = (path: string) => signInUrl(`/auth/login?return=${encodeURIComponent(path)}`);
    expect(from('/?loginError=identity_conflict')).toBe('/sign-in?return=%2F&loginError=identity_conflict');
    expect(from('/p/shop?a=1&loginError=no_access#x')).toBe('/sign-in?return=%2Fp%2Fshop%3Fa%3D1%23x&loginError=no_access');
    expect(from('/?loginError=Call+555-0100')).toBe('/sign-in?return=%2F&loginError=failed');
    expect(from('//evil.example.com/?loginError=no_access')).toBe('/sign-in?return=%2F');
  });
});
