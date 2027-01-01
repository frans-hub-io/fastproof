package io.franshub.fastproof.allure;

import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;

import java.io.IOException;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** A server whose answers are made by the test. */
final class Hostile implements AutoCloseable {
    interface Handler {
        /** {@code false} leaves the request to the normal answer. */
        boolean handle(Hostile s, HttpExchange ex, String path, String body) throws Exception;
    }

    record Seen(String method, String path, Map<String, List<String>> headers, String body) {
    }

    final List<Seen> seen = new CopyOnWriteArrayList<>();
    private final HttpServer server;
    private final ExecutorService pool = Executors.newCachedThreadPool(r -> {
        final Thread t = new Thread(r, "hostile");
        t.setDaemon(true);
        return t;
    });

    Hostile(final Handler h) throws IOException {
        server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.setExecutor(pool);
        server.createContext("/", ex -> {
            final String body = new String(ex.getRequestBody().readAllBytes(), StandardCharsets.UTF_8);
            final String path = ex.getRequestURI().getPath();
            seen.add(new Seen(ex.getRequestMethod(), path, Map.copyOf(ex.getRequestHeaders()), body));
            try {
                if (!h.handle(this, ex, path, body)) {
                    normal(ex, path, body);
                }
            } catch (Exception e) {
                // the client is gone
            } finally {
                ex.close();
            }
        });
        server.start();
    }

    private void normal(final HttpExchange ex, final String path, final String body) throws IOException {
        if (path.endsWith("/launches")) {
            json(ex, 201, "{\"id\":\"L1\",\"number\":7}");
        } else if (path.endsWith("/attachments") || path.endsWith("/complete")) {
            json(ex, 201, "{\"id\":\"A1\"}");
        } else if (path.endsWith("/results")) {
            json(ex, 202, "{\"accepted\":" + body.lines().filter(l -> !l.isBlank()).count() + ",\"duplicates\":0,\"rejected\":[]}");
        } else {
            json(ex, 200, "{}");
        }
    }

    String url() {
        return "http://127.0.0.1:" + server.getAddress().getPort();
    }

    static boolean json(final HttpExchange ex, final int status, final String body) throws IOException {
        final byte[] b = body.getBytes(StandardCharsets.UTF_8);
        ex.sendResponseHeaders(status, b.length);
        ex.getResponseBody().write(b);
        return true;
    }

    /** An answer that does not end: {@code chunk} every {@code pauseMs}. */
    static boolean stream(final HttpExchange ex, final int chunk, final long pauseMs) throws IOException, InterruptedException {
        ex.sendResponseHeaders(200, 0);
        final byte[] b = " ".repeat(chunk).getBytes(StandardCharsets.UTF_8);
        try (OutputStream out = ex.getResponseBody()) {
            for (int i = 0; i < 4000; i++) {
                out.write(b);
                out.flush();
                Thread.sleep(pauseMs);
            }
        }
        return true;
    }

    @Override
    public void close() {
        pool.shutdownNow();
        server.stop(0);
    }
}
