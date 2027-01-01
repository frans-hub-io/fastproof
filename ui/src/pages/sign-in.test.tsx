import { FransHubProvider } from '@franshub/ui-shell';
import { render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { loginErrorText } from '../lib/loginError';
import SignInPage from './SignIn';

function open(query: string): void {
  window.history.replaceState(null, '', `/sign-in${query}`);
  render(
    <FransHubProvider env="test">
      <SignInPage />
    </FransHubProvider>,
  );
}

describe('sign-in page', () => {
  afterEach(() => {
    window.history.replaceState(null, '', '/');
  });

  it('says why a sign-in failed', () => {
    open('?return=%2F&loginError=identity_conflict&reason=expired');
    expect(screen.getByTestId('sign-in-error')).toHaveTextContent(loginErrorText('identity_conflict') ?? '');
    expect(screen.queryByTestId('sign-in-expired')).toBeNull();
  });

  it('never shows text from the address', () => {
    open('?return=%2F&loginError=Call%20555-0100');
    expect(screen.getByTestId('sign-in-error')).toHaveTextContent(loginErrorText('failed') ?? '');
    expect(document.body).not.toHaveTextContent('555-0100');
  });

  it('shows no message without an error', () => {
    open('?return=%2F');
    expect(screen.queryByTestId('sign-in-error')).toBeNull();
  });
});
