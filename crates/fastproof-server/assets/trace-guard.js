// Runs before the vendored service worker of the trace viewer: the viewer opens only traces this
// FastProof server signed, and files and snapshots of a trace get a policy of their own. A snapshot
// needs the base address of its page: without it the styles and images it recorded are not found.
(() => {
  const here = self.location.origin;
  const signed = (v) => {
    try {
      const u = new URL(v, here);
      return u.origin === here && u.pathname.startsWith('/api/v1/media/') && !u.search;
    } catch {
      return false;
    }
  };
  const refused = () =>
    new Response(JSON.stringify({ error: 'This viewer opens only traces of its FastProof server. Open the trace from a test result.' }), {
      status: 403,
      headers: { 'Content-Type': 'application/json', 'X-Content-Type-Options': 'nosniff', 'Content-Security-Policy': "default-src 'none'" },
    });
  const limit = async (path, answer) => {
    const r = await answer;
    const file = path.startsWith('/file/') || path === '/file';
    if (!file && !path.startsWith('/snapshot/')) return r;
    const headers = new Headers(r.headers);
    headers.append('Content-Security-Policy', file ? "sandbox; default-src 'none'" : "object-src 'none'; form-action 'none'; frame-src 'self' data:; base-uri http: https:; connect-src 'self'");
    headers.set('X-Content-Type-Options', 'nosniff');
    return new Response(r.body, { status: r.status, statusText: r.statusText, headers });
  };
  const listen = self.addEventListener.bind(self);
  self.addEventListener = (type, handler, options) => {
    if (type !== 'fetch') return listen(type, handler, options);
    listen('fetch', (e) => {
      const u = new URL(e.request.url);
      if (u.origin === here && !u.searchParams.getAll('trace').every(signed)) return e.respondWith(refused());
      handler({
        request: e.request,
        clientId: e.clientId,
        resultingClientId: e.resultingClientId,
        respondWith: (answer) => e.respondWith(u.origin === here ? limit(u.pathname, answer) : answer),
      });
    });
  };
})();
