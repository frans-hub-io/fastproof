package io.franshub.fastproof;

import java.io.IOException;
import java.io.InputStream;
import java.io.PrintStream;
import java.net.URLEncoder;
import java.net.http.HttpRequest;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.time.OffsetDateTime;
import java.time.ZoneOffset;
import java.time.format.DateTimeFormatter;
import java.util.ArrayList;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.locks.ReentrantLock;

/**
 * Sends results, logs and attachments to FastProof following reporters/PROTOCOL.md: one background sender,
 * ordered single in-flight results, retries with backoff, a circuit breaker and an offline spool.
 * Nothing here throws into the caller.
 */
final class Client {
    static final String VERSION = Http.VERSION;
    private static final int RESULT_BATCH = 500;
    private static final int RESULT_BYTES = 4 * 1024 * 1024;
    private static final int LOG_BATCH = 1000;
    private static final int MAX_QUEUED_LOGS = 20_000;
    private static final int MAX_LOG_MESSAGE = 64 * 1024;
    private static final int BREAKER = 5;
    private static final int MASK_TEXT_BYTES = 4 * 1024 * 1024;

    /** A file to upload for an attempt: on disk ({@code path}) or in memory ({@code body}). */
    record FileRef(String name, String contentType, Path path, byte[] body) {
    }

    record Summary(String launchId, Integer launchNumber, int sent, int spooled, int lost, int attachments, boolean offline,
            String offlineReason, Path spoolDir) {
    }

    private record Item(Map<String, Object> result, boolean running, int bytes) {
    }

    final Config cfg;
    final Masker masker;
    private final PrintStream out;
    private final Http http;
    private final Object lock = new Object();
    private final ReentrantLock sendLock = new ReentrantLock();
    private final List<Item> queue = new ArrayList<>();
    private final List<Map<String, Object>> logs = new ArrayList<>();
    private final Map<String, Integer> seq = new ConcurrentHashMap<>();
    private final Map<String, String> uploads = new ConcurrentHashMap<>();
    private final Map<String, Object> uploadLocks = new ConcurrentHashMap<>();
    private final Set<String> warned = ConcurrentHashMap.newKeySet();
    private final Set<String> inflight = ConcurrentHashMap.newKeySet();
    private final ExecutorService pipeline = Executors.newFixedThreadPool(4, r -> daemon(r, "fastproof-upload"));
    private final AtomicInteger sent = new AtomicInteger();
    private final AtomicInteger lost = new AtomicInteger();
    private final AtomicInteger attachments = new AtomicInteger();
    private final Spool spool;
    private volatile String launchId;
    private volatile Integer launchNumber;
    private volatile boolean offline;
    private volatile String offlineReason = "";
    private volatile boolean running;
    private volatile String logsState;
    private volatile String directOff = "";
    private volatile int failures;
    private volatile boolean stop;
    private Thread sender;

    Client(final Config cfg, final PrintStream out) {
        this.cfg = cfg;
        this.out = Safe.lines(out);
        this.masker = new Masker(cfg.secretEnv, cfg.secretValues, cfg.secretPatterns, cfg.env);
        this.http = new Http(cfg);
        this.offline = cfg.offline;
        this.offlineReason = cfg.offline ? "offline mode" : "";
        this.running = cfg.runningResults;
        this.logsState = cfg.liveLogs ? "unknown" : "off";
        this.spool = new Spool(cfg, VERSION);
    }

    private static Thread daemon(final Runnable r, final String name) {
        final Thread t = new Thread(r, name);
        t.setDaemon(true);
        return t;
    }

    void info(final String msg) {
        if (!cfg.quiet) {
            out.println("[fastproof] " + msg);
        }
    }

    void warnOnce(final String key, final String msg) {
        if (!warned.add(String.valueOf(key))) {
            return;
        }
        String text;
        try {
            text = masker.mask(msg);
        } catch (RuntimeException | Error e) {
            text = "a message cannot be shown: " + e.getClass().getName();
        }
        out.println("[fastproof] " + text);
    }

    /** Runs a part of the reporting called from a test; an error in it is a warning. {@code false} after an error. */
    boolean quietly(final Runnable body) {
        try {
            body.run();
            return true;
        } catch (RuntimeException | Error e) {
            warnOnce("hook:" + e.getClass().getSimpleName(), "reporter error (ignored): " + Safe.printable(e));
            return false;
        }
    }

    /** Counts a result that can neither be sent nor saved. */
    void lost() {
        lost.incrementAndGet();
    }

    void start() {
        final String notice = PrivateFiles.tightenRoot(cfg.spoolDir);
        if (notice != null) {
            warnOnce("spool-dir", notice);
        }
        final String property = Safe.tokenPropertyWarning();
        if (property != null) {
            warnOnce("token-property", property);
        }
        if (offline) {
            return;
        }
        final String warning = Safe.plainHttpWarning(cfg.url, cfg.token);
        if (warning != null) {
            warnOnce("http", warning);
        }
        sender = daemon(this::loop, "fastproof-sender");
        sender.start();
    }

    private void loop() {
        while (!stop) {
            try {
                Thread.sleep(cfg.batchIntervalMs);
                pump();
            } catch (InterruptedException e) {
                return;
            } catch (RuntimeException | Error e) {
                warnOnce("sender", "reporting error (ignored): " + Safe.printable(e));
            }
        }
    }

    // ---- HTTP -------------------------------------------------------------------------------------------

    private Http.Resp call(final String suffix, final String contentType, final HttpRequest.BodyPublisher body, final Map<String, String> headers, final int retries) {
        return http.post(cfg.project, suffix, contentType, body, headers, retries);
    }

    private Http.Resp call(final String suffix, final String contentType, final HttpRequest.BodyPublisher body, final Map<String, String> headers,
            final int retries, final long timeoutMs) {
        return http.post(cfg.project, suffix, contentType, body, headers, retries, timeoutMs);
    }

    static long backoff(final int attempt) {
        return Http.backoff(attempt);
    }

    private static HttpRequest.BodyPublisher ndjson(final List<Map<String, Object>> lines) {
        final StringBuilder sb = new StringBuilder();
        for (final Map<String, Object> l : lines) {
            sb.append(Json.write(l)).append('\n');
        }
        return HttpRequest.BodyPublishers.ofString(sb.toString());
    }

    private void failed(final Http.Resp r) {
        if (r.status() > 0 && !r.retryable()) {
            if (r.status() == 401 || r.status() == 403 || r.status() == 404) {
                goOffline("HTTP " + r.status());
            } else {
                warnOnce("fatal:" + r.status(), "the server refused a request: HTTP " + r.status());
            }
            return;
        }
        if (++failures >= BREAKER) {
            goOffline(r.error().isEmpty() ? "HTTP " + r.status() : r.error());
        }
    }

    private void goOffline(final String reason) {
        if (offline) {
            return;
        }
        offlineReason = reason;
        final List<Item> q;
        synchronized (lock) {
            offline = true;
            q = new ArrayList<>(queue);
            queue.clear();
            logs.clear();
        }
        warnOnce("offline", "reporting continues offline (" + reason + "); results go to " + cfg.spoolDir);
        for (final Item i : q) {
            if (!i.running()) {
                spoolResult(i.result(), List.of(), true);
            }
        }
    }

    private void ensureLaunch(final int retries) {
        if (launchId != null || offline) {
            return;
        }
        final Http.Resp r = call("", "application/json", HttpRequest.BodyPublishers.ofString(Json.write(cfg.launch)), Map.of(), retries);
        if (r.ok()) {
            final Map<String, Object> m = Json.object(r.body());
            if (m.get("id") instanceof String id) {
                launchId = id;
                launchNumber = m.get("number") instanceof Number n ? n.intValue() : null;
                failures = 0;
            }
        } else {
            failed(r);
        }
    }

    // ---- queueing ---------------------------------------------------------------------------------------

    void openRunning(final Map<String, Object> result) {
        if (!running || offline) {
            return;
        }
        final Map<String, Object> r = new LinkedHashMap<>(result);
        r.put("status", "running");
        enqueue(r, true);
    }

    /** {@code false} when reporting went offline: nobody sends the queue any more. */
    private boolean enqueue(final Map<String, Object> result, final boolean isRunning) {
        final int bytes = Json.write(result).length();
        synchronized (lock) {
            if (offline) {
                return false;
            }
            queue.add(new Item(result, isRunning, bytes));
            return true;
        }
    }

    void log(final String resultId, final int attempt, final String level, final String stream, final String message, final String step) {
        if ("off".equals(logsState) || offline) {
            return;
        }
        final String key = resultId + "\0" + attempt;
        final Map<String, Object> line = new LinkedHashMap<>();
        line.put("resultId", resultId);
        line.put("attempt", attempt);
        line.put("seq", seq.merge(key, 1, Integer::sum) - 1);
        line.put("ts", System.currentTimeMillis());
        line.put("level", level);
        line.put("stream", stream);
        final String m = masker.mask(message);
        line.put("message", m.length() > MAX_LOG_MESSAGE ? m.substring(0, MAX_LOG_MESSAGE) : m);
        if (step != null) {
            line.put("step", masker.mask(step));
        }
        synchronized (lock) {
            logs.add(line);
            if (logs.size() > MAX_QUEUED_LOGS) {
                logs.subList(0, logs.size() - MAX_QUEUED_LOGS).clear();
            }
        }
    }

    /** Uploads the attempt's files in the background, then queues the final result. */
    void finish(final Map<String, Object> result, final List<FileRef> files, final boolean passed) {
        final String rid = (String) result.get("id");
        inflight.add(rid);
        try {
            pipeline.submit(() -> {
                try {
                    runPipeline(result, files, passed);
                } catch (RuntimeException | Error e) {
                    lost();
                    warnOnce("pipeline", "reporting error (ignored): " + Safe.printable(e));
                } finally {
                    inflight.remove(rid);
                }
            });
        } catch (RuntimeException e) {
            inflight.remove(rid);
            lost();
            warnOnce("late", "a test ended after the end of the run; its result is not reported");
        }
    }

    private record Prepared(String name, String contentType, Path path, byte[] body, String sha256, long size) {
    }

    private Prepared prepare(final FileRef f) {
        try {
            long size = f.body() != null ? f.body().length : fileSize(f.path());
            if (size > cfg.maxAttachmentBytes) {
                warnOnce("big:" + f.name(), "attachment " + f.name() + " is too large; skipped");
                return null;
            }
            byte[] body = f.body();
            Path path = f.body() != null ? null : f.path();
            if (masker.active() && isText(f.contentType()) && size <= MASK_TEXT_BYTES) {
                final byte[] raw = body != null ? body : Files.readAllBytes(path);
                final String text = new String(raw, StandardCharsets.UTF_8);
                final String masked = masker.mask(text);
                if (!masked.equals(text)) {
                    body = masked.getBytes(StandardCharsets.UTF_8);
                    path = null;
                    size = body.length;
                }
            }
            return new Prepared(f.name(), f.contentType(), path, body, sha256(body, path), size);
        } catch (IOException | RuntimeException e) {
            warnOnce("read:" + f.name(), "cannot read attachment " + f.name() + ": " + e.getMessage());
            return null;
        }
    }

    private static long fileSize(final Path path) throws IOException {
        if (!Files.isRegularFile(path)) {
            throw new IOException("not a regular file");
        }
        return Files.size(path);
    }

    static boolean isText(final String ct) {
        final String base = ct == null ? "" : ct.split(";")[0].strip().toLowerCase();
        return base.startsWith("text/") || base.equals("application/json") || base.equals("application/x-ndjson") || base.endsWith("+json");
    }

    private static String sha256(final byte[] body, final Path path) throws IOException {
        try {
            final MessageDigest md = MessageDigest.getInstance("SHA-256");
            if (body != null) {
                md.update(body);
            } else {
                try (InputStream in = Files.newInputStream(path)) {
                    final byte[] buf = new byte[1 << 16];
                    for (int n = in.read(buf); n >= 0; n = in.read(buf)) {
                        md.update(buf, 0, n);
                    }
                }
            }
            return HexFormat.of().formatHex(md.digest());
        } catch (java.security.NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    private void runPipeline(final Map<String, Object> result, final List<FileRef> files, final boolean passed) {
        final List<Prepared> prepared = new ArrayList<>();
        for (final FileRef f : files) {
            final Prepared p = prepare(f);
            if (p != null) {
                prepared.add(p);
            }
        }
        if (launchId == null && !offline) {
            ensureLaunch(1);
        }
        final List<Map<String, Object>> refs = new ArrayList<>();
        final List<Prepared> pending = new ArrayList<>();
        for (final Prepared p : prepared) {
            final String id = upload(p);
            if (id.equals("retry")) {
                pending.add(p);
            } else if (!id.equals("skip")) {
                refs.add(ref(id, p));
            }
        }
        result.put("attachments", refs);
        if (offline || !pending.isEmpty()) {
            spoolResult(result, pending, passed);
            return;
        }
        if (!enqueue(result, false)) {
            spoolResult(result, pending, passed);
        }
    }

    private static Map<String, Object> ref(final String id, final Prepared p) {
        final Map<String, Object> r = new LinkedHashMap<>();
        r.put("id", id);
        r.put("name", p.name());
        r.put("contentType", p.contentType());
        return r;
    }

    private String upload(final Prepared p) {
        final Object l = uploadLocks.computeIfAbsent(p.sha256(), k -> new Object());
        synchronized (l) {
            final String known = uploads.get(p.sha256());
            if (known != null) {
                return known;
            }
            if (offline || launchId == null) {
                return "retry";
            }
            if (directAllowed(p)) {
                final String id = direct(p);
                if (id != null) {
                    if (!id.equals("retry")) {
                        attachments.incrementAndGet();
                        uploads.put(p.sha256(), id);
                        failures = 0;
                    }
                    return id;
                }
            }
            final HttpRequest.BodyPublisher body;
            try {
                body = body(p);
            } catch (IOException e) {
                warnOnce("read:" + p.name(), "cannot read attachment " + p.name());
                return "skip";
            }
            final Http.Resp r = call("/" + Http.segment(launchId) + "/attachments", p.contentType(), body,
                    Map.of("X-FastProof-Attachment-Name", headerValue(p.name())), 2, Http.attachmentTimeout(p.size()));
            if (r.ok() && Json.object(r.body()).get("id") instanceof String id) {
                attachments.incrementAndGet();
                uploads.put(p.sha256(), id);
                failures = 0;
                return id;
            }
            if (r.status() == 400 || r.status() == 413 || r.status() == 415 || r.status() == -1) {
                warnOnce("att:" + r.status(), "attachment " + p.name() + " rejected: HTTP " + r.status());
                return "skip";
            }
            failed(r);
            return "retry";
        }
    }

    private static HttpRequest.BodyPublisher body(final Prepared p) throws IOException {
        return p.body() != null ? HttpRequest.BodyPublishers.ofByteArray(p.body()) : HttpRequest.BodyPublishers.ofFile(p.path());
    }

    private boolean directAllowed(final Prepared p) {
        return cfg.directUploads && directOff.isEmpty() && p.size() >= cfg.directUploadMinBytes;
    }

    /**
     * Direct upload (PROTOCOL.md section 5a): the attachment id, {@code "retry"} (spool it) or {@code null} (use the
     * server path for this file).
     */
    private String direct(final Prepared p) {
        final Map<String, Object> item = new LinkedHashMap<>();
        item.put("sha256", p.sha256());
        item.put("size", p.size());
        item.put("contentType", p.contentType());
        item.put("name", p.name());
        final Http.Resp ask = call("/" + Http.segment(launchId) + "/attachments/direct", "application/json",
                HttpRequest.BodyPublishers.ofString(Json.write(Map.of("items", List.of(item)))), Map.of(), 2);
        if (!ask.ok()) {
            if (ask.status() == 404 || ask.status() == 405 || ask.status() == 501) {
                directOff = "the server does not offer direct uploads";
                return null;
            }
            if (ask.retryable()) {
                failed(ask);
                return "retry";
            }
            warnOnce("direct:a" + ask.status(), "direct upload of " + p.name() + " refused (HTTP " + ask.status() + "); sent through the server");
            return null;
        }
        final List<Object> items = Json.array(Json.object(ask.body()).get("items"));
        final Map<String, Object> t = items.isEmpty() ? Map.of() : Json.object(items.get(0));
        if ("exists".equals(t.get("status")) && t.get("id") instanceof String id) {
            return id;
        }
        if (!"upload".equals(t.get("status")) || !(t.get("url") instanceof String url) || !(t.get("uploadId") instanceof String uploadId)) {
            return null;
        }
        final Safe.Target target = Safe.uploadTarget(cfg.url, url, t.get("headers"));
        if (target == null) {
            directOff = "the server named an upload address that cannot be used";
            warnOnce("direct:target", "direct uploads off: " + directOff + "; attachments go through the server");
            return null;
        }
        final Http.Resp put;
        try {
            put = http.put(target, body(p), Http.attachmentTimeout(p.size()));
        } catch (IOException e) {
            warnOnce("read:" + p.name(), "cannot read attachment " + p.name());
            return "skip";
        }
        if (put.status() <= 0) {
            directOff = "the S3 store is not reachable";
            warnOnce("direct:unreachable", "direct uploads off: the S3 store is not reachable; attachments go through the server");
            return null;
        }
        if (!put.ok()) {
            warnOnce("direct:" + put.status(), "the S3 store answered " + put.status() + " to a direct upload; sent through the server");
            return null;
        }
        for (int attempt = 0; attempt < 6; attempt++) {
            final Http.Resp done = call("/" + Http.segment(launchId) + "/attachments/direct/" + Http.segment(uploadId) + "/complete", "application/json",
                    HttpRequest.BodyPublishers.noBody(), Map.of(), 2);
            if (done.ok() && Json.object(done.body()).get("id") instanceof String id) {
                return id;
            }
            if (done.status() == 409 && (done.code().equals("not_uploaded") || done.code().equals("verification_in_progress"))) {
                if (!http.pause(backoff(attempt))) {
                    return "retry";
                }
                continue;
            }
            if (done.retryable()) {
                failed(done);
                return "retry";
            }
            warnOnce("direct:c" + done.status(), "direct upload of " + p.name() + " not accepted (HTTP " + done.status() + "); sent through the server");
            return null;
        }
        return null;
    }

    static String headerValue(final String name) {
        for (int i = 0; i < name.length(); i++) {
            final char c = name.charAt(i);
            if (c < 0x20 || c > 0x7e) {
                return URLEncoder.encode(name, StandardCharsets.UTF_8).replace("+", "%20");
            }
        }
        return name;
    }

    private void spoolResult(final Map<String, Object> result, final List<Prepared> blobs, final boolean passed) {
        final List<Map<String, Object>> kept = new ArrayList<>();
        final List<Object> refs = new ArrayList<>(Json.array(result.get("attachments")));
        for (final Prepared b : blobs) {
            if (spool.addBlob(b.sha256(), b.size(), passed, b.path(), b.body())) {
                final Map<String, Object> m = new LinkedHashMap<>();
                m.put("sha256", b.sha256());
                m.put("name", b.name());
                m.put("contentType", b.contentType());
                m.put("size", b.size());
                kept.add(m);
                refs.add(ref("blob:" + b.sha256(), b));
            }
        }
        final Map<String, Object> r = new LinkedHashMap<>(result);
        r.put("attachments", refs);
        if (!spool.append(r, kept)) {
            lost();
        }
        if (!spool.error().isEmpty()) {
            warnOnce("spool", "cannot write to " + cfg.spoolDir + ": " + spool.error());
        }
    }

    // ---- sending ----------------------------------------------------------------------------------------

    void pump() {
        sendLock.lock();
        try {
            if (offline) {
                return;
            }
            if (launchId == null) {
                ensureLaunch(0);
            }
            if (launchId == null) {
                return;
            }
            probeLogs();
            sendResults();
            sendLogs();
        } finally {
            sendLock.unlock();
        }
    }

    private void probeLogs() {
        if (!"unknown".equals(logsState)) {
            return;
        }
        final Http.Resp r = call("/" + Http.segment(launchId) + "/logs", "application/x-ndjson", HttpRequest.BodyPublishers.ofString(""), Map.of(), 0);
        if (r.status() == 404 || r.status() == 405 || r.status() == 501) {
            logsState = "off";
            synchronized (lock) {
                logs.clear();
            }
        } else if (r.ok()) {
            logsState = "on";
        }
    }

    private List<Item> take() {
        synchronized (lock) {
            final List<Item> batch = new ArrayList<>();
            int size = 0;
            while (!queue.isEmpty() && batch.size() < RESULT_BATCH) {
                final Item next = queue.get(0);
                if (!batch.isEmpty() && size + next.bytes() > RESULT_BYTES) {
                    break;
                }
                batch.add(queue.remove(0));
                size += next.bytes();
            }
            return batch;
        }
    }

    private void requeue(final List<Item> items) {
        synchronized (lock) {
            queue.addAll(0, items);
        }
    }

    private void sendResults() {
        while (!offline && !http.ended()) {
            final List<Item> batch = take();
            if (batch.isEmpty()) {
                return;
            }
            final List<Map<String, Object>> lines = new ArrayList<>();
            for (final Item i : batch) {
                lines.add(i.result());
            }
            final Http.Resp r = call("/" + Http.segment(launchId) + "/results", "application/x-ndjson", ndjson(lines), Map.of(), 0);
            if (!r.ok()) {
                if (r.status() == 413 && batch.size() > 1) {
                    final List<Item> big = new ArrayList<>();
                    for (final Item i : batch) {
                        big.add(new Item(i.result(), i.running(), RESULT_BYTES));
                    }
                    requeue(big);
                    continue;
                }
                if (r.status() == 413) {
                    lost.addAndGet((int) batch.stream().filter(i -> !i.running()).count());
                    warnOnce("413", "a result is too large for the server");
                    continue;
                }
                final List<Item> back = new ArrayList<>();
                for (final Item i : batch) {
                    if (!i.running()) {
                        back.add(i);
                    }
                }
                requeue(back);
                failed(r);
                return;
            }
            failures = 0;
            final Set<Integer> rejected = new java.util.HashSet<>();
            for (final Object o : Json.array(Json.object(r.body()).get("rejected"))) {
                final Map<String, Object> rej = Json.object(o);
                final int idx = rej.get("index") instanceof Number n ? n.intValue() : -1;
                rejected.add(idx);
                if (idx >= 0 && idx < batch.size() && batch.get(idx).running()) {
                    running = false;
                } else {
                    lost.incrementAndGet();
                    warnOnce("rej:" + Safe.printable(rej.get("message"), 40), "the server rejected a result: " + rej.get("message"));
                }
            }
            for (int i = 0; i < batch.size(); i++) {
                if (!batch.get(i).running() && !rejected.contains(i)) {
                    sent.incrementAndGet();
                }
            }
        }
    }

    private void sendLogs() {
        while (!offline && !"off".equals(logsState) && !http.ended()) {
            final List<Map<String, Object>> batch;
            synchronized (lock) {
                final int n = Math.min(LOG_BATCH, logs.size());
                batch = new ArrayList<>(logs.subList(0, n));
                logs.subList(0, n).clear();
            }
            if (batch.isEmpty()) {
                return;
            }
            final Http.Resp r = call("/" + Http.segment(launchId) + "/logs", "application/x-ndjson", ndjson(batch), Map.of(), 0);
            if (r.ok()) {
                logsState = "on";
                failures = 0;
            } else if (r.status() == 404 || r.status() == 405 || r.status() == 501 || (r.status() > 0 && !r.retryable())) {
                logsState = "off";
                synchronized (lock) {
                    logs.clear();
                }
                return;
            } else {
                synchronized (lock) {
                    logs.addAll(0, batch);
                }
                failed(r);
                return;
            }
        }
    }

    /** Waits until everything queued so far is sent (not spooled), for the end of a test session that may be followed by another. */
    void drain(final long timeoutMs) {
        final long deadline = System.currentTimeMillis() + timeoutMs;
        http.threadDeadline(deadline);
        try {
            while (System.currentTimeMillis() < deadline && !inflight.isEmpty()) {
                Thread.sleep(20);
            }
            while (!offline && System.currentTimeMillis() < deadline) {
                final int before;
                synchronized (lock) {
                    before = queue.size() + logs.size();
                }
                if (before == 0) {
                    if (senderIdle(deadline)) {
                        return;
                    }
                    continue;
                }
                if (!sendLock.tryLock(Math.max(0, deadline - System.currentTimeMillis()), TimeUnit.MILLISECONDS)) {
                    return;
                }
                try {
                    pump();
                } finally {
                    sendLock.unlock();
                }
                final int after;
                synchronized (lock) {
                    after = queue.size() + logs.size();
                }
                if (after >= before) {
                    Thread.sleep(Math.min(100, Math.max(1, deadline - System.currentTimeMillis())));
                }
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        } catch (RuntimeException | Error e) {
            warnOnce("drain", "reporting error (ignored): " + Safe.printable(e));
        } finally {
            http.threadDeadline(null);
        }
    }

    /**
     * A batch taken from the queue is neither queued nor sent until its request ends; waiting for the send lock waits
     * for it, and a failed send puts the batch back.
     */
    private boolean senderIdle(final long deadline) throws InterruptedException {
        if (!sendLock.tryLock(Math.max(0, deadline - System.currentTimeMillis()), TimeUnit.MILLISECONDS)) {
            return false;
        }
        try {
            synchronized (lock) {
                return queue.isEmpty() && logs.isEmpty();
            }
        } finally {
            sendLock.unlock();
        }
    }

    /** Counters so far, for a progress line. */
    Summary progress() {
        return new Summary(launchId, launchNumber, sent.get(), spool.opened() ? spool.written() : 0, lost.get(),
                attachments.get(), offline, offlineReason, spool.opened() ? spool.dir() : null);
    }

    boolean logsLive() {
        return !"off".equals(logsState);
    }

    // ---- closing ----------------------------------------------------------------------------------------

    Summary close(final String status) {
        final long deadline = System.currentTimeMillis() + cfg.flushTimeoutMs;
        http.deadline(deadline);
        try {
            stop = true;
            if (sender != null) {
                sender.interrupt();
            }
            pipeline.shutdown();
            while (System.currentTimeMillis() < deadline && !inflight.isEmpty()) {
                Thread.sleep(20);
            }
            while (!offline && System.currentTimeMillis() < deadline) {
                final int before;
                synchronized (lock) {
                    before = queue.size() + logs.size();
                }
                if (before == 0) {
                    if (senderIdle(deadline)) {
                        break;
                    }
                    continue;
                }
                pump();
                final int after;
                synchronized (lock) {
                    after = queue.size() + logs.size();
                }
                if (after >= before) {
                    Thread.sleep(Math.min(200, Math.max(1, deadline - System.currentTimeMillis())));
                }
            }
            final boolean leftover;
            senderIdle(System.currentTimeMillis() + 2000); // a request cut off by the deadline gives its results back
            synchronized (lock) {
                leftover = !inflight.isEmpty() || queue.stream().anyMatch(i -> !i.running());
            }
            if (leftover) {
                goOffline(offlineReason.isEmpty() ? "the flush timeout was reached" : offlineReason);
                final long grace = System.currentTimeMillis() + 2000;
                while (!inflight.isEmpty() && System.currentTimeMillis() < grace) {
                    Thread.sleep(20); // the upload threads write their results to the spool
                }
            }
            final boolean wantFinish = cfg.finishLaunch.equals("always") || (cfg.finishLaunch.equals("auto") && cfg.ownLaunch);
            if (spool.opened()) {
                spool.end(wantFinish ? status : null);
            } else if (wantFinish && launchId != null && System.currentTimeMillis() < deadline) {
                final Map<String, Object> body = new LinkedHashMap<>();
                body.put("status", status);
                call("/" + Http.segment(launchId) + "/finish", "application/json", HttpRequest.BodyPublishers.ofString(Json.write(body)), Map.of(), 1);
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        } catch (RuntimeException | Error e) {
            warnOnce("close", "reporting error (ignored): " + Safe.printable(e));
        }
        int flushedResults = 0;
        if (!cfg.url.isEmpty() && !cfg.offline && (launchId != null || !offline) && Files.exists(cfg.spoolDir, LinkOption.NOFOLLOW_LINKS)
                && System.currentTimeMillis() < deadline) {
            try {
                final SpoolFlush.Result fr = new SpoolFlush(http, cfg).run(cfg.spoolDir, null, deadline, cfg.project, Safe.serverId(cfg.url),
                        spool.dir().getFileName().toString());
                SpoolFlush.skipLines(cfg.spoolDir, fr.skipped()).forEach(l -> warnOnce(l, l));
                if (fr.sessions() > 0 || fr.results() > 0) {
                    info("sent " + fr.results() + " results saved by earlier runs");
                }
                if (spool.opened() && !Files.exists(spool.dir())) {
                    flushedResults = spool.written();
                }
            } catch (RuntimeException | Error e) {
                warnOnce("flush", "reporting error (ignored): " + Safe.printable(e));
            }
        }
        final boolean spooled = spool.opened() && Files.exists(spool.dir());
        return new Summary(launchId, launchNumber, sent.get() + flushedResults, spooled ? spool.written() : 0, lost.get(),
                attachments.get(), offline, offlineReason, spooled ? spool.dir() : null);
    }

    /** UTC timestamp used in session names. */
    static String stamp() {
        return OffsetDateTime.now(ZoneOffset.UTC).format(DateTimeFormatter.ofPattern("yyyyMMdd'T'HHmmss"));
    }
}
