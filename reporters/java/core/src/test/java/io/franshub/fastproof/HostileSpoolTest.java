package io.franshub.fastproof;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.ByteArrayOutputStream;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.attribute.PosixFilePermissions;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

/** Direct uploads to addresses the server names, and spool directories with foreign content. */
class HostileSpoolTest {
    @TempDir
    Path dir;

    private final ByteArrayOutputStream log = new ByteArrayOutputStream();

    private Config config(final String url) {
        final Config cfg = Config.resolve(new HashMap<>(Map.of("FASTPROOF_URL", url, "FASTPROOF_TOKEN", "test-token-abcdef", "FASTPROOF_PROJECT", "demo",
                "FASTPROOF_SPOOL_DIR", dir.resolve("spool").toString(), "FASTPROOF_FLUSH_TIMEOUT_MS", "3000",
                "FASTPROOF_DIRECT_UPLOAD_MIN_BYTES", "1")), dir);
        cfg.batchIntervalMs = 20;
        return cfg;
    }

    private static Map<String, Object> result(final String id) {
        return new LinkedHashMap<>(Map.of("id", id, "name", id, "fullName", "s > " + id, "status", "passed", "start", 1, "stop", 2, "retry", 0));
    }

    private static Path plant(final Path root, final String id, final Map<String, Object> extra, final String lines) throws Exception {
        final Path d = Files.createDirectories(root.resolve(id));
        Files.createDirectory(d.resolve("blobs"));
        final Map<String, Object> meta = new LinkedHashMap<>(Map.of("v", 1, "reporter", "java/0.1.0", "project", "demo",
                "launch", Map.of("externalId", "ext-" + id, "name", id), "pid", 1, "host", "elsewhere", "ended", true));
        meta.putAll(extra);
        Files.writeString(d.resolve("meta.json"), Json.write(meta));
        Files.writeString(d.resolve("results.ndjson"), lines != null ? lines : Json.write(Map.of("v", 1, "result", result(id), "blobs", List.of())) + "\n");
        return d;
    }

    private static void fifo(final Path p) throws Exception {
        Files.deleteIfExists(p);
        assertEquals(0, new ProcessBuilder("mkfifo", p.toString()).start().waitFor());
    }

    private static boolean ask(final com.sun.net.httpserver.HttpExchange ex, final String path, final Map<String, Object> target) throws Exception {
        if (!path.endsWith("/attachments/direct")) {
            return false;
        }
        final Map<String, Object> item = new LinkedHashMap<>(Map.of("sha256", "x", "status", "upload", "uploadId", "u1"));
        item.putAll(target);
        return Hostile.json(ex, 200, Json.write(Map.of("items", List.of(item))));
    }

    private Client.Summary upload(final Hostile srv) {
        final Client c = new Client(config(srv.url()), new PrintStream(log, true));
        c.start();
        c.finish(result("r1"), List.of(new Client.FileRef("shot", "application/octet-stream", null, "attachment bytes".getBytes(StandardCharsets.UTF_8))), false);
        return c.close("finished");
    }

    @Test
    void directUploadSendsTheSignedHeadersWithoutTheToken() throws Exception {
        try (Hostile store = new Hostile((s, ex, path, body) -> Hostile.json(ex, 200, "ok"))) {
            final Map<String, Object> target = Map.of("url", store.url() + "/b/k?sig=1",
                    "headers", Map.of("Content-Type", "application/octet-stream", "x-amz-checksum-sha256", "YWJj"));
            try (Hostile srv = new Hostile((s, ex, path, body) -> ask(ex, path, target))) {
                assertEquals(1, upload(srv).sent());
            }
            assertEquals(1, store.seen.size());
            assertEquals("attachment bytes", store.seen.get(0).body());
            assertFalse(store.seen.get(0).headers().containsKey("Authorization"));
            assertEquals(List.of("YWJj"), store.seen.get(0).headers().get("X-amz-checksum-sha256"));
        }
    }

    @Test
    void otherTargetsAndRedirectsGoThroughTheServer() throws Exception {
        try (Hostile other = new Hostile((s, ex, path, body) -> Hostile.json(ex, 200, "ok"));
                Hostile redirect = new Hostile((s, ex, path, body) -> {
                    ex.getResponseHeaders().add("Location", other.url() + "/after");
                    return Hostile.json(ex, 307, "");
                })) {
            final List<Map<String, Object>> targets = List.of(
                    Map.of("url", "file:///etc/hostname", "headers", Map.of()),
                    Map.of("url", other.url() + "/x", "headers", Map.of("authorization", "Basic eDp5")),
                    Map.of("url", other.url() + "/x", "headers", Map.of("x-other", "1")),
                    Map.of("url", other.url() + "/x", "headers", Map.of("content-type", "a\r\nx-b: c")),
                    Map.of("url", other.url() + "/x", "headers", "none"),
                    Map.of("url", redirect.url() + "/x", "headers", Map.of()));
            for (final Map<String, Object> t : targets) {
                try (Hostile srv = new Hostile((s, ex, path, body) -> ask(ex, path, t))) {
                    assertEquals(1, upload(srv).sent(), t.toString());
                    assertTrue(srv.seen.stream().anyMatch(q -> q.path().endsWith("/attachments")), t.toString());
                }
            }
            assertEquals(0, other.seen.size());
        }
    }

    @Test
    void uploadTargetRules() {
        assertNotNull(Safe.uploadTarget("https://fp.example.com", "https://s3.example.com/k", null));
        assertNotNull(Safe.uploadTarget("http://fp.example.com", "http://s3.example.com/k", Map.of()));
        assertNull(Safe.uploadTarget("https://fp.example.com", "http://s3.example.com/k", null));
        assertNull(Safe.uploadTarget("https://fp.example.com", "https://u:p@s3.example.com/k", null));
        assertNull(Safe.uploadTarget("http://fp.example.com", "ftp://s3.example.com/k", null));
    }

    @Test
    void aRunSendsOnlySessionsOfThisUserServerAndProject() throws Exception {
        try (Hostile srv = new Hostile((s, ex, path, body) -> false)) {
            final Path root = dir.resolve("spool");
            final String server = Safe.serverId(srv.url());
            plant(root, "good", Map.of("server", server, "mac", Safe.sessionMac("test-token-abcdef", server, "demo", "good", "ext-good")), null);
            plant(root, "othertoken", Map.of("server", server, "mac", Safe.sessionMac("another-token", server, "demo", "othertoken", "ext-othertoken")), null);
            plant(root, "noserver", Map.of(), null);
            plant(root, "otherserver", Map.of("server", Safe.serverId("https://other.example.com")), null);
            plant(root, "otherproject", Map.of("server", server, "project", "shop"), null);
            final Path writable = plant(root, "writable", Map.of("server", server), null);
            Files.setPosixFilePermissions(writable, PosixFilePermissions.fromString("rwxrwxrwx"));
            final Client c = new Client(config(srv.url()), new PrintStream(log, true));
            c.start();
            c.close("finished");
            final List<String> sent = new ArrayList<>();
            srv.seen.stream().filter(q -> q.path().endsWith("/launches")).forEach(q -> sent.add(String.valueOf(Json.object(Json.parse(q.body())).get("externalId"))));
            sent.removeIf(e -> !e.startsWith("ext-"));
            assertEquals(List.of("ext-good"), sent);
            final String text = log.toString(StandardCharsets.UTF_8);
            for (final String line : List.of("2 saved sessions in " + root + " not sent: recorded for another FASTPROOF_URL",
                    "1 saved session in " + root + " not sent: recorded with another token",
                    "1 saved session in " + root + " not sent: recorded for another project",
                    "1 saved session in " + root + " not sent: other users can change them")) {
                assertTrue(text.contains(line), line + "\n" + text);
            }
            final Config cfg = config(srv.url());
            final SpoolFlush.Result r = new SpoolFlush(new Http(cfg), cfg).run(root, null, System.currentTimeMillis() + 10_000, "demo");
            assertEquals(4, r.sessions());
            assertEquals(4, r.foreign());
            assertEquals(Map.of("otherproject", "project"), r.skipped());
        }
    }

    @Test
    void specialFilesLinksAndBrokenSessions() throws Exception {
        final Path root = dir.resolve("spool");
        final Path secret = Files.writeString(dir.resolve("secret"), Json.write(Map.of("v", 1, "result", result("leak"), "blobs", List.of())) + "\n");
        fifo(plant(root, "fifo-meta", Map.of(), null).resolve("meta.json"));
        fifo(plant(root, "fifo-results", Map.of(), null).resolve("results.ndjson"));
        fifo(plant(root, "fifo-progress", Map.of(), null).resolve("progress.json"));
        final Path linked = plant(root, "link-results", Map.of(), null).resolve("results.ndjson");
        Files.delete(linked);
        Files.createSymbolicLink(linked, secret);
        Files.createSymbolicLink(root.resolve("link-session"), plant(dir.resolve("far"), "far", Map.of(), null));
        for (final Map.Entry<String, String> e : Map.of("null", "null", "list", "[]", "deep", "[".repeat(200_000), "nolaunch", "{\"v\":1,\"project\":\"demo\"}").entrySet()) {
            Files.writeString(plant(root, "bad-" + e.getKey(), Map.of(), null).resolve("meta.json"), e.getValue());
        }
        Files.writeString(plant(root, "negative", Map.of(), null).resolve("progress.json"), "{\"lines\": -5}");
        plant(root, "odd-lines", Map.of(), "5\nnull\n{\"blobs\": 3}\n{\"result\": {\"attachments\": 4}}\n" + "[".repeat(200_000) + "\n");
        final Path away = Files.createDirectory(dir.resolve("away"));
        Files.writeString(away.resolve("2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881"), "x");
        final Path blobs = plant(root, "link-blobs", Map.of(), "{\"v\":1,\"result\":{\"id\":\"lb\",\"name\":\"lb\"},\"blobs\":[{\"sha256\":"
                + "\"2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881\",\"name\":\"x\",\"contentType\":\"a/b\",\"size\":1}]}\n").resolve("blobs");
        Files.delete(blobs);
        Files.createSymbolicLink(blobs, away);
        try (Hostile srv = new Hostile((s, ex, path, body) -> false)) {
            final Config cfg = config(srv.url());
            final SpoolFlush.Result r = new SpoolFlush(new Http(cfg), cfg).run(root, null, System.currentTimeMillis() + 20_000, null);
            final String bodies = String.join("\n", srv.seen.stream().map(Hostile.Seen::body).toList());
            assertFalse(bodies.contains("leak") || bodies.contains("ext-far"));
            assertTrue(srv.seen.stream().noneMatch(q -> q.path().endsWith("/attachments")));
            for (final String id : List.of("negative", "fifo-progress", "lb")) {
                assertTrue(bodies.contains("\"id\":\"" + id + "\""), id);
            }
            assertTrue(Files.exists(root.resolve("link-results")));
            final java.util.TreeMap<String, String> why = new java.util.TreeMap<>();
            for (final String id : List.of("fifo-meta", "fifo-results", "link-results", "link-session", "bad-null", "bad-list", "bad-deep", "bad-nolaunch")) {
                why.put(id, "file");
            }
            assertEquals(why, r.skipped());
        }
    }
}
