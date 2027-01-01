// A failed sign-in comes back to `/?loginError=<code>`. The sign-in page shows a text of this list, never
// anything from the address.

const GENERAL = 'The sign-in did not work. Try again. If it fails again, ask your FastProof administrator.';

const TEXTS = new Map<string, string>([
  ['invalid_state', 'This sign-in expired or was started in another browser. Sign in again. If it fails again, allow cookies for this site.'],
  ['idp_error', 'The identity provider did not complete the sign-in. Try again. If it fails again, ask the administrator of your identity provider.'],
  ['unavailable', 'Single sign-on is not available right now. Try again in a minute. If it stays this way, tell your FastProof administrator.'],
  ['failed', GENERAL],
  ['no_access', 'You have no access to FastProof yet. Ask your FastProof administrator for a role.'],
  ['identity_conflict', 'FastProof could not accept this account. Ask your FastProof administrator to check your user name.'],
]);

/** The text for a `loginError` code, a general one for an unknown code, null without a code. */
export function loginErrorText(code: string | null): string | null {
  return code === null ? null : (TEXTS.get(code) ?? GENERAL);
}

/** Takes the code out of a return path, so that the next sign-in does not come back with it. */
export function takeLoginError(path: string): { path: string; code: string | null } {
  const u = new URL(path, window.location.origin);
  const code = u.searchParams.get('loginError');
  if (code === null) return { path, code: null };
  u.searchParams.delete('loginError');
  return { path: u.pathname + u.search + u.hash, code: TEXTS.has(code) ? code : 'failed' };
}
