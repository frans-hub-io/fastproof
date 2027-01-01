package io.franshub.fastproof;

import java.io.IOException;
import java.net.URI;
import java.net.URLEncoder;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.security.SecureRandom;
import java.time.Duration;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionStage;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.Flow;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

/**
 * The HTTP calls of PROTOCOL.md: bearer token, no redirects, backoff with full jitter, limits for the time and the size
 * of an answer, nothing is thrown. No request and no pause between retries goes past the {@link #deadline}.
 */
final class Http {
    static final String VERSION = "0.1.0";
    /** Largest answer read from the server; its answers are small JSON documents. */
    static final int MAX_ANSWER_BYTES = 4 * 1024 * 1024;
    private static final SecureRandom RANDOM = new SecureRandom();
    private static final Set<String> RESTRICTED = Set.of("content-length", "host", "connection", "expect", "upgrade", "transfer-encoding");

    record Resp(int status, Object body, long retryAfterMs, String error) {
        boolean ok() {
            return status >= 200 && status < 300;
        }

        boolean retryable() {
            return status == 0 || status == 408 || status == 429 || status >= 500;
        }

        String code() {
            return Json.object(body).get("code") instanceof String s ? s : "";
        }
    }

    private final Config cfg;
    private final HttpClient http;
    private volatile long deadline = Long.MAX_VALUE;
    private final ThreadLocal<Long> threadDeadline = new ThreadLocal<>();

    Http(final Config cfg) {
        this.cfg = cfg;
        this.http = HttpClient.newBuilder().followRedirects(HttpClient.Redirect.NEVER).connectTimeout(Duration.ofSeconds(10)).build();
    }

    /** Ends every request and pause at this moment (milliseconds since the epoch). */
    void deadline(final long at) {
        deadline = at;
    }

    /** The same for the calls of the current thread only; {@code null} takes it away. */
    void threadDeadline(final Long at) {
        if (at == null) {
            threadDeadline.remove();
        } else {
            threadDeadline.set(at);
        }
    }

    /** Whether the time for the calls of this thread is over. */
    boolean ended() {
        return System.currentTimeMillis() >= ends();
    }

    private long ends() {
        final Long own = threadDeadline.get();
        return own == null ? deadline : Math.min(own, deadline);
    }

    /** Milliseconds for sending an attachment: two minutes, and one second more for each 512 KiB. */
    static long attachmentTimeout(final long bytes) {
        return 120_000L + Math.max(0, bytes) * 1000 / (512 * 1024);
    }

    /** Waits before a retry; {@code false} when the deadline comes first or the thread is interrupted. */
    boolean pause(final long ms) {
        final long end = System.currentTimeMillis() + ms;
        try {
            for (long left = ms; left > 0; left = end - System.currentTimeMillis()) {
                if (end >= ends()) {
                    return false;
                }
                Thread.sleep(Math.min(left, 100));
            }
            return true;
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return false;
        }
    }

    static long backoff(final int attempt) {
        final long exp = Math.min(8000, 250L << Math.min(attempt, 16));
        return exp / 2 + (long) (RANDOM.nextDouble() * (exp / 2));
    }

    /** An id from an answer as one path segment. */
    static String segment(final String id) {
        return URLEncoder.encode(id, StandardCharsets.UTF_8).replace("+", "%20").replace(".", "%2E");
    }

    String launches(final String project, final String suffix) {
        return cfg.url.replaceAll("/+$", "") + "/api/v1/projects/" + project + "/launches" + suffix;
    }

    Resp post(final String project, final String suffix, final String contentType, final HttpRequest.BodyPublisher body,
            final Map<String, String> headers, final int retries) {
        return post(project, suffix, contentType, body, headers, retries, cfg.requestTimeoutMs);
    }

    Resp post(final String project, final String suffix, final String contentType, final HttpRequest.BodyPublisher body,
            final Map<String, String> headers, final int retries, final long timeoutMs) {
        Resp last = new Resp(0, null, 0, "no request");
        for (int attempt = 0; attempt <= retries; attempt++) {
            last = once(launches(project, suffix), "POST", contentType, body, headers, true, timeoutMs);
            if (!last.retryable() || attempt == retries || !pause(last.retryAfterMs() > 0 ? last.retryAfterMs() : backoff(attempt))) {
                return last;
            }
        }
        return last;
    }

    /** A pre-signed PUT: no bearer token, no redirects, never retried here, the answer's body is not read. */
    Resp put(final Safe.Target target, final HttpRequest.BodyPublisher body, final long timeoutMs) {
        return once(target.url().toString(), "PUT", null, body, target.headers(), false, timeoutMs);
    }

    private Resp once(final String url, final String method, final String contentType, final HttpRequest.BodyPublisher body,
            final Map<String, String> headers, final boolean auth, final long timeoutMs) {
        try {
            final HttpRequest.Builder b = HttpRequest.newBuilder(URI.create(url)).timeout(Duration.ofMillis(timeoutMs));
            if (auth) {
                b.header("accept", "application/json").header("user-agent", "fastproof-java/" + VERSION);
                if (contentType != null) {
                    b.header("content-type", contentType.chars().allMatch(c -> c >= 0x20 && c <= 0x7e) ? contentType : "application/octet-stream");
                }
                if (!cfg.token.isEmpty()) {
                    b.header("authorization", "Bearer " + cfg.token);
                }
            }
            for (final Map.Entry<String, String> h : headers.entrySet()) {
                if (!RESTRICTED.contains(h.getKey().toLowerCase())) {
                    b.header(h.getKey(), h.getValue());
                }
            }
            b.method(method, body);
            final HttpResponse<String> r = send(b.build(), timeoutMs, auth);
            long ra = 0;
            final String h = r.headers().firstValue("retry-after").orElse(null);
            if (h != null) {
                try {
                    ra = Math.min(Math.max(Long.parseLong(h.strip()), 0), 60) * 1000;
                } catch (NumberFormatException e) {
                    ra = 0;
                }
            }
            return new Resp(r.statusCode(), parse(r.body()), ra, "");
        } catch (IOException e) {
            return new Resp(0, null, 0, String.valueOf(e));
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return new Resp(0, null, 0, "interrupted");
        } catch (RuntimeException e) {
            return new Resp(-1, null, 0, String.valueOf(e));
        }
    }

    /** Any answer that is not JSON (an error page of a proxy) counts by its status alone. */
    private static Object parse(final String body) {
        try {
            return body.isEmpty() ? null : Json.parse(body);
        } catch (RuntimeException e) {
            return null;
        }
    }

    /** One exchange, headers and body, within {@code timeoutMs} and the deadline. */
    private HttpResponse<String> send(final HttpRequest request, final long timeoutMs, final boolean read)
            throws IOException, InterruptedException {
        final long end = System.currentTimeMillis() + timeoutMs;
        final CompletableFuture<HttpResponse<String>> answer = http.sendAsync(request, info -> new Answer(read));
        try {
            while (true) {
                final long left = Math.min(end, ends()) - System.currentTimeMillis();
                if (left <= 0) {
                    throw new IOException("timed out");
                }
                try {
                    return answer.get(Math.min(left, 200), TimeUnit.MILLISECONDS);
                } catch (TimeoutException e) {
                    continue;
                } catch (ExecutionException e) {
                    throw e.getCause() instanceof IOException io ? io : new IOException(String.valueOf(e.getCause()));
                }
            }
        } finally {
            answer.cancel(true);
        }
    }

    /** The text of an answer up to {@link #MAX_ANSWER_BYTES}; an unread answer is empty. */
    private static final class Answer implements HttpResponse.BodySubscriber<String> {
        private final boolean read;
        private final CompletableFuture<String> body = new CompletableFuture<>();
        private final java.io.ByteArrayOutputStream bytes = new java.io.ByteArrayOutputStream();
        private Flow.Subscription subscription;

        Answer(final boolean read) {
            this.read = read;
        }

        @Override
        public CompletionStage<String> getBody() {
            return body;
        }

        @Override
        public void onSubscribe(final Flow.Subscription s) {
            subscription = s;
            if (read) {
                s.request(1);
            } else {
                body.complete("");
                s.cancel();
            }
        }

        @Override
        public void onNext(final List<ByteBuffer> items) {
            for (final ByteBuffer b : items) {
                if (bytes.size() + (long) b.remaining() > MAX_ANSWER_BYTES) {
                    subscription.cancel();
                    body.completeExceptionally(new IOException("the answer is too large"));
                    return;
                }
                final byte[] chunk = new byte[b.remaining()];
                b.get(chunk);
                bytes.write(chunk, 0, chunk.length);
            }
            subscription.request(1);
        }

        @Override
        public void onError(final Throwable e) {
            body.completeExceptionally(e);
        }

        @Override
        public void onComplete() {
            body.complete(bytes.toString(StandardCharsets.UTF_8));
        }
    }
}
