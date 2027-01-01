import { describe, expect, it, vi } from 'vitest';
import { removeOldTraceWorker } from './oldTraceWorker';

describe('removeOldTraceWorker', () => {
  it('removes the worker below /trace/ and no other', async () => {
    const reg = (scope: string) => ({ scope, unregister: vi.fn(() => Promise.resolve(true)) });
    const old = reg('https://fastproof.example.com/trace/');
    const other = reg('https://fastproof.example.com/');
    await removeOldTraceWorker({ getRegistrations: () => Promise.resolve([old, other] as unknown as ServiceWorkerRegistration[]) });
    expect(old.unregister).toHaveBeenCalledOnce();
    expect(other.unregister).not.toHaveBeenCalled();
  });

  it('is silent without service workers', async () => {
    await expect(removeOldTraceWorker(undefined)).resolves.toBeUndefined();
    await expect(removeOldTraceWorker({ getRegistrations: () => Promise.reject(new Error('insecure')) })).resolves.toBeUndefined();
  });
});
