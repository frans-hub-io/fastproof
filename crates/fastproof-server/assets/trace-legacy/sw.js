// Replaces the service worker that releases before 0.2.4 registered at this address: it removes
// itself and sends the tabs it controlled back to the server.
self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (e) => {
  e.waitUntil(
    (async () => {
      await self.clients.claim();
      const tabs = await self.clients.matchAll({ type: 'window' });
      await self.registration.unregister();
      await Promise.all(tabs.map((c) => c.navigate('/trace/').catch(() => undefined)));
    })(),
  );
});
