/**
 * Releases before 0.2.4 had a trace viewer with a service worker below `/trace/`. This app
 * registers no service worker, so a worker left there by such a release is removed.
 */
export async function removeOldTraceWorker(container?: Pick<ServiceWorkerContainer, 'getRegistrations'>): Promise<void> {
  const workers = container ?? ('serviceWorker' in navigator ? navigator.serviceWorker : null);
  if (!workers) return;
  try {
    const all = await workers.getRegistrations();
    await Promise.all(all.filter((r) => new URL(r.scope).pathname.startsWith('/trace')).map((r) => r.unregister()));
  } catch {
    /* not available in this context */
  }
}
