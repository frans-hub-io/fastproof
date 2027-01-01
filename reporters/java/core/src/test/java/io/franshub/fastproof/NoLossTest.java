package io.franshub.fastproof;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.ByteArrayOutputStream;
import java.io.PrintStream;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.attribute.PosixFilePermissions;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.TimeUnit;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

/** A result is sent, saved or named in a message, and reporting never fails a test. */
class NoLossTest {
    static final String TOKEN = "test-token-abcdef";

    @TempDir
    Path dir;

    private final ByteArrayOutputStream log = new ByteArrayOutputStream();

    private Map<String, String> env(final Map<String, String> extra) {
        final Map<String, String> env = new HashMap<>(Map.of("FASTPROOF_TOKEN", TOKEN, "FASTPROOF_PROJECT", "demo",
                "FASTPROOF_SPOOL_DIR", dir.resolve("spool").toString(), "FASTPROOF_FLUSH_TIMEOUT_MS", "1500"));
        env.putAll(extra);
        return env;
    }

    private String text() {
        return log.toString(StandardCharsets.UTF_8);
    }

    /** Saves one result without a server and lists the spool, in a process of its own. */
    public static void main(final String[] args) {
        final Map<String, String> env = Map.of("FASTPROOF_OFFLINE", "true", "FASTPROOF_PROJECT", "demo", "FASTPROOF_SPOOL_DIR", args[0]);
        final Reporter r = Reporter.start(env, Path.of(args[0]).getParent(), System.out, false);
        r.begin(new TestDescriptor("ju", "k", "t"), 0).finish("passed", (Throwable) null);
        r.close();
        System.exit(Flush.run(new String[] {"list"}, env, System.out, System.out));
    }

    @Test
    void resultsAreSavedWithoutATemporaryDirectory() throws Exception {
        final Path out = dir.resolve("out.txt");
        final Process p = new ProcessBuilder(Path.of(System.getProperty("java.home"), "bin", "java").toString(),
                "-Djava.io.tmpdir=" + dir.resolve("missing"), "-cp", System.getProperty("java.class.path"), NoLossTest.class.getName(),
                dir.resolve("spool").toString()).redirectErrorStream(true).redirectOutput(out.toFile()).start();
        assertTrue(p.waitFor(30, TimeUnit.SECONDS));
        final String text = Files.readString(out);
        assertEquals(0, p.exitValue(), text);
        assertTrue(text.contains("1 saved to"), text);
        assertTrue(text.contains("\tended"), text);
        assertFalse(text.contains("not sent"), text);
    }

    @Test
    void aSpoolThatCannotBeWrittenIsNamed() throws Exception {
        Files.writeString(dir.resolve("file"), "x");
        final Reporter r = Reporter.start(env(Map.of("FASTPROOF_OFFLINE", "true", "FASTPROOF_SPOOL_DIR", dir.resolve("file").resolve("spool").toString())), dir,
                new PrintStream(log, true), false);
        r.begin(new TestDescriptor("ju", "k", "t"), 0).finish("passed", (Throwable) null);
        r.close();
        assertTrue(text().contains("cannot write to"), text());
        assertTrue(text().contains("could not be reported"), text());
    }

    @Test
    void drainEndsInTime() throws Exception {
        try (Hostile srv = new Hostile((s, ex, path, body) -> {
            if (!path.endsWith("/results")) {
                return false;
            }
            Thread.sleep(400);
            return Hostile.json(ex, 413, "{}");
        })) {
            final Config cfg = Config.resolve(env(Map.of("FASTPROOF_URL", srv.url())), dir);
            cfg.batchIntervalMs = 20;
            final Client c = new Client(cfg, new PrintStream(log, true));
            c.start();
            for (int i = 0; i < 40; i++) {
                c.finish(new LinkedHashMap<>(Map.of("id", "r" + i, "name", "r" + i, "status", "passed")), List.of(), true);
            }
            final long started = System.currentTimeMillis();
            c.drain(1000);
            final long took = System.currentTimeMillis() - started;
            assertTrue(took < 2500, took + " ms");
            final Client.Summary sum = c.close("finished");
            assertEquals(40, sum.spooled() + sum.lost());
        }
    }

    @Test
    void sessionMacIsTheSameInEveryReporter() {
        final String server = Safe.serverId("https://fastproof.example.com/base");
        assertEquals("5e741467c65872ff6c2ed31aabfc78553b5b94e955a1cb2078fb7e34147a7978", server);
        assertEquals("fc47033ff89fa57cae50125acad23f53cb0d20bd9cb96612d7d4e13baea14cd2",
                Safe.sessionMac("fp_example-token", server, "shop", "20270101T010114-5530-7b0ce8fd", "ci-é-1"));
        assertEquals("", Safe.sessionMac("", server, "shop", "s", "e"));
    }

    @Test
    void attachmentTimeGrowsWithTheSize() {
        assertEquals(120_000, Http.attachmentTimeout(0));
        assertEquals(1_144_000, Http.attachmentTimeout(512L * 1024 * 1024));
    }

    @Test
    void sessionsLeftInTheSpoolAreNamed() {
        final Path root = Path.of("/data/spool");
        final List<String> lines = SpoolFlush.skipLines(root, Map.of("a", "owner:4242", "b", "owner:4242", "c", "file"));
        assertEquals(2, lines.size(), lines.toString());
        assertTrue(lines.get(0).startsWith("1 saved session in /data/spool not sent (c): a link"), lines.toString());
        assertTrue(lines.get(1).startsWith("2 saved sessions in /data/spool not sent: owned by user 4242, this is user "), lines.toString());
        assertTrue(lines.get(1).contains("run the flush command as user 4242"), lines.toString());
        assertEquals(List.of("saved sessions are not sent: /data/spool is a link; set FASTPROOF_SPOOL_DIR to the real directory"),
                SpoolFlush.skipLines(root, Map.of("", "link")));
    }

    @Test
    void flushEndsWithOneWhenASessionStays() throws Exception {
        final Path bad = Files.createDirectories(dir.resolve("spool").resolve("20270101T000000-1-ab"));
        Files.writeString(bad.resolve("meta.json"), "[]");
        try (Hostile srv = new Hostile((s, ex, path, body) -> false)) {
            final Map<String, String> env = env(Map.of("FASTPROOF_URL", srv.url()));
            final PrintStream out = new PrintStream(log, true);
            assertEquals(0, Flush.run(new String[] {"list"}, env, out, out));
            assertTrue(text().contains("1 saved session in"), text());
            assertEquals(1, Flush.run(new String[] {"flush"}, env, out, out));
            assertEquals(2, text().split("1 saved session in", -1).length - 1, text());
        }
    }

    @Test
    void anExistingSpoolDirectoryBecomesPrivate() throws Exception {
        final Path root = Files.createDirectory(dir.resolve("spool"));
        Files.setPosixFilePermissions(root, PosixFilePermissions.fromString("rwxr-xr-x"));
        Files.createDirectory(root.resolve("20270101T000000-1-ab"));
        Reporter.start(env(Map.of("FASTPROOF_OFFLINE", "true")), dir, new PrintStream(log, true), false).close();
        assertEquals(0, (Integer) Files.getAttribute(root, "unix:mode", LinkOption.NOFOLLOW_LINKS) & 077);
        assertEquals("*\n", Files.readString(root.resolve(".gitignore")));
        assertEquals(1, text().lines().count(), text());

        Files.setPosixFilePermissions(root, PosixFilePermissions.fromString("rwxr-xr-x"));
        Files.writeString(root.resolve("notes.txt"), "x");
        Reporter.start(env(Map.of("FASTPROOF_OFFLINE", "true")), dir, new PrintStream(log, true), false).close();
        assertEquals(0755, (Integer) Files.getAttribute(root, "unix:mode", LinkOption.NOFOLLOW_LINKS) & 0777);
        assertTrue(text().contains("also holds other files"), text());
    }

    @Test
    void aTokenOnTheCommandLineIsNamed() {
        System.setProperty("fastproof.token", "fp_example-token");
        try {
            Reporter.start(env(Map.of("FASTPROOF_OFFLINE", "true")), dir, new PrintStream(log, true), false).close();
        } finally {
            System.clearProperty("fastproof.token");
        }
        assertTrue(text().contains("the token comes from the system property fastproof.token"), text());
        assertFalse(text().contains("fp_example-token"), text());
    }

    private static final class Broken extends RuntimeException {
        @Override
        public String getMessage() {
            throw new IllegalStateException("no message");
        }

        @Override
        public void printStackTrace(final PrintWriter w) {
            throw new StackOverflowError();
        }
    }

    @Test
    void oddArgumentsDoNotFailATest() throws Exception {
        try (FakeServer srv = new FakeServer(TOKEN, true, true)) {
            final Reporter r = Reporter.start(env(Map.of("FASTPROOF_URL", srv.url(), "FASTPROOF_FLUSH_TIMEOUT_MS", "4000")), dir, new PrintStream(log, true), false);
            final Attempt a = r.begin(new TestDescriptor("ju", "k", null).label("x", "y"), 0);
            FastProof.attach(null, null, new byte[] {1});
            FastProof.attach("odd type", "a\r\nb: c", new byte[] {2});
            FastProof.attach(null, (String) null);
            FastProof.attachFile(Path.of("/"));
            FastProof.attachFile(null, null, dir.resolve("missing"));
            FastProof.label(null, null);
            FastProof.log(null, null);
            FastProof.log("odd", "text");
            FastProof.step(null, () -> { });
            a.parameter("p", null);
            a.replaceParameters(List.<String[]>of(new String[] {null, null}));
            final Throwable broken = new Broken();
            try {
                FastProof.step("fails", () -> {
                    throw broken;
                });
            } catch (Throwable t) {
                assertEquals(broken, t);
            }
            a.finish("broken", broken);
            a.finish(null, (Throwable) null);
            r.record(null, 0, "skipped", "reason");
            r.drain();
            r.close();
            r.close();
            assertEquals(1, srv.results.size());
            final Map<String, Object> res = srv.results.values().iterator().next();
            assertEquals("broken", res.get("status"));
            assertEquals(2, srv.attachmentBodies.size());
            assertTrue(String.valueOf(res.get("error")).contains("the message cannot be read"), String.valueOf(res.get("error")));
        }
    }
}
