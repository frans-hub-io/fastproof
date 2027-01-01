package io.franshub.fastproof.allure;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.ByteArrayOutputStream;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.stream.Stream;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

/** The client against a server that misbehaves, and the files it keeps. */
class HostileTest {
    static final String TOKEN = "test-token-abcdef";

    @TempDir
    Path dir;

    private final ByteArrayOutputStream log = new ByteArrayOutputStream();

    private Client client(final String url, final Map<String, String> extra) {
        final Map<String, String> env = new HashMap<>();
        env.put("FASTPROOF_URL", url);
        env.put("FASTPROOF_TOKEN", TOKEN);
        env.put("FASTPROOF_PROJECT", "demo");
        env.put("FASTPROOF_SPOOL_DIR", dir.resolve("spool").toString());
        env.put("FASTPROOF_FLUSH_TIMEOUT_MS", "1500");
        env.putAll(extra);
        final Config cfg = Config.resolve(env, dir, dir.resolve("allure-results"));
        cfg.batchIntervalMs = 20;
        cfg.requestTimeoutMs = 60_000;
        return new Client(cfg, new PrintStream(log, true));
    }

    private static Map<String, Object> result(final String id) {
        final Map<String, Object> m = new LinkedHashMap<>();
        m.put("id", id);
        m.put("name", id);
        m.put("fullName", "suite > " + id);
        m.put("status", "failed");
        m.put("start", 1);
        m.put("stop", 2);
        m.put("retry", 0);
        return m;
    }

    private long spooledLines() throws Exception {
        try (Stream<Path> s = Files.walk(dir.resolve("spool"))) {
            return Files.readAllLines(s.filter(p -> p.getFileName().toString().equals("results.ndjson")).findFirst().orElseThrow()).size();
        }
    }

    private void holds(final String name, final Hostile.Handler h) throws Exception {
        try (Hostile srv = new Hostile(h)) {
            final Client c = client(srv.url(), Map.of("FASTPROOF_SPOOL_DIR", dir.resolve("spool").toString()));
            c.start();
            c.finish(result("r1"), List.of(), false);
            Thread.sleep(300);
            final long started = System.currentTimeMillis();
            final Client.Summary s = c.close("finished");
            final long took = System.currentTimeMillis() - started;
            assertTrue(took < 5000, name + ": " + took + " ms");
            assertEquals(1, s.spooled(), name);
            assertEquals(0, s.lost(), name);
            assertEquals(1, spooledLines(), name);
        }
    }

    @Test
    void silentServerCannotHoldTheEndOfTheRun() throws Exception {
        holds("silent", (s, ex, path, body) -> {
            Thread.sleep(20_000);
            return true;
        });
    }

    @Test
    void slowAnswerCannotHoldTheEndOfTheRun() throws Exception {
        holds("drip", (s, ex, path, body) -> Hostile.stream(ex, 1, 50));
    }

    @Test
    void endlessAnswerCannotHoldTheEndOfTheRun() throws Exception {
        holds("endless", (s, ex, path, body) -> Hostile.stream(ex, 1 << 20, 0));
    }

    @Test
    void longRetryAfterCannotHoldTheEndOfTheRun() throws Exception {
        holds("wait", (s, ex, path, body) -> {
            ex.getResponseHeaders().add("Retry-After", "60");
            return Hostile.json(ex, 503, "{}");
        });
    }

    @Test
    void resultsWithoutAnAnswerAreSaved() throws Exception {
        holds("results", (s, ex, path, body) -> {
            if (!path.endsWith("/results")) {
                return false;
            }
            Thread.sleep(20_000);
            return true;
        });
    }

    @Test
    void answersOfOtherTypesAndDeepDocumentsDoNotBreakTheRun() throws Exception {
        for (final String summary : List.of("{\"accepted\":\"many\",\"rejected\":[null,5,{\"index\":\"x\",\"message\":7}]}", "[".repeat(200_000), "<html>")) {
            try (Hostile srv = new Hostile((s, ex, path, body) -> path.endsWith("/results") && Hostile.json(ex, 202, summary))) {
                final Client c = client(srv.url(), Map.of());
                c.start();
                c.finish(result("r1"), List.of(), true);
                final Client.Summary s = c.close("finished");
                assertEquals(1, s.sent());
            }
        }
    }

    @Test
    void serverTextIsPrintedWithoutCommands() throws Exception {
        final String rejected = "{\"accepted\":0,\"rejected\":[{\"index\":0,\"message\":"
                + "\"bad\\n::error file=a::x\\r\\n##vso[task.setvariable]y \\u001b[31m##teamcity[x] section_start:1:a\"}]}";
        try (Hostile srv = new Hostile((s, ex, path, body) -> path.endsWith("/results") && Hostile.json(ex, 202, rejected))) {
            final Client c = client(srv.url(), Map.of());
            c.start();
            c.finish(result("r1"), List.of(), true);
            c.close("finished");
        }
        final List<String> lines = log.toString(StandardCharsets.UTF_8).lines().toList();
        assertEquals(1, lines.size(), lines.toString());
        assertTrue(lines.get(0).contains("the server rejected a result: bad : :error"), lines.toString());
        assertTrue(lines.get(0).chars().noneMatch(ch -> ch < 0x20 || ch >= 0x7f && ch < 0xa0));
        for (final String word : List.of("::error", "##vso", "##teamcity", "section_start:")) {
            assertFalse(lines.get(0).contains(word), word);
        }
    }

    @Test
    void spoolIsPrivateAndIgnoredByGit() throws Exception {
        final Client c = client("", Map.of("FASTPROOF_OFFLINE", "true"));
        final Path shot = Files.write(dir.resolve("shot.png"), new byte[64]);
        c.finish(result("r1"), List.of(file(shot)), false);
        assertEquals(1, c.close("finished").spooled());
        final List<Path> all;
        try (Stream<Path> s = Files.walk(dir.resolve("spool"))) {
            all = s.toList();
        }
        assertEquals(7, all.size(), all.toString());
        for (final Path p : all) {
            assertEquals(0, (Integer) Files.getAttribute(p, "unix:mode", LinkOption.NOFOLLOW_LINKS) & 077, p.toString());
        }
        assertEquals("*\n", Files.readString(dir.resolve("spool").resolve(".gitignore")));
    }

    @Test
    void spoolIsNotWrittenThroughALink() throws Exception {
        final Path elsewhere = Files.createDirectory(dir.resolve("elsewhere"));
        Files.createSymbolicLink(dir.resolve("spool"), elsewhere);
        final Client c = client("", Map.of("FASTPROOF_OFFLINE", "true"));
        c.finish(result("r1"), List.of(), false);
        assertTrue(c.close("finished").lost() >= 1);
        assertTrue(log.toString(StandardCharsets.UTF_8).contains("is a link"), log.toString());
        try (Stream<Path> s = Files.list(elsewhere)) {
            assertEquals(0, s.count());
        }
    }

    @Test
    void attachmentsThatAreNotFilesAreLeftOut() throws Exception {
        final Path pipe = dir.resolve("pipe");
        assertEquals(0, new ProcessBuilder("mkfifo", pipe.toString()).start().waitFor());
        try (Hostile srv = new Hostile((s, ex, path, body) -> false)) {
            final Client c = client(srv.url(), Map.of());
            c.start();
            c.finish(result("r1"), List.of(file(pipe)), false);
            assertEquals(1, c.close("finished").sent());
        }
    }

    private static Client.FileRef file(final Path p) {
        return new Client.FileRef("file", "text/plain", p);
    }

    @Test
    void printableText() {
        assertEquals("a : :error::b", Safe.printable("a\r\n::error::b"));
        assertEquals(": :set-output name=x::1", Safe.printable("::set-output name=x::1"));
        assertEquals("tests/a.py::TestX::test_y [1]", Safe.printable("tests/a.py::TestX::test_y [1]"));
        assertEquals("# #[error]x # #vso[y] # #teamcity[z]", Safe.printable("##[error]x ##vso[y] ##teamcity[z]"));
        assertEquals("a b c d", Safe.printable("a\u202eb\u009bc\u2028d"));
        assertEquals(2001, Safe.printable("x".repeat(5000)).length());
    }

    @Test
    void addressesAreSentWithoutUserInfo() {
        assertEquals("https://git.example.com/a/b.git", Safe.cleanUrl("https://ci:s3cret@git.example.com/a/b.git?token=x#y"));
        assertEquals("https://git.example.com/a", Safe.cleanUrl("https://a@b:c@git.example.com/a"));
        assertEquals("git@git.example.com:a/b.git", Safe.cleanUrl("git@git.example.com:a/b.git"));
        assertEquals("git.example.com:a/b.git", Safe.cleanUrl("ci:s3cret@git.example.com:a/b.git"));
        final Ci ci = Ci.detect(Map.of("JENKINS_URL", "x", "JOB_NAME", "j", "BUILD_NUMBER", "1",
                "BUILD_URL", "https://u:p@ci.example.com/job/1/", "GIT_URL", "https://u:p@git.example.com/a/b"));
        assertEquals("https://ci.example.com/job/1/", ci.ci.get("url"));
        assertEquals("https://git.example.com/a/b", ci.vcs.get("repository"));
    }

    @Test
    void plainHttpIsNamedOnceExceptForThisMachine() {
        assertNotNull(Safe.plainHttpWarning("http://fp.example.com", TOKEN));
        for (final String u : List.of("https://fp.example.com", "http://localhost:8080", "http://127.0.0.1:1", "http://[::1]:1")) {
            assertNull(Safe.plainHttpWarning(u, TOKEN), u);
        }
        assertNull(Safe.plainHttpWarning("http://fp.example.com", ""));
    }

    @Test
    void serverIdIsTheSameInEveryReporter() {
        assertEquals("5e741467c65872ff6c2ed31aabfc78553b5b94e955a1cb2078fb7e34147a7978",
                Safe.serverId("HTTPS://user:pw@FastProof.Example.com:443/base/"));
    }

    @Test
    void sessionMacIsTheSameInEveryReporter() {
        assertEquals("fc47033ff89fa57cae50125acad23f53cb0d20bd9cb96612d7d4e13baea14cd2", Safe.sessionMac("fp_example-token",
                Safe.serverId("https://fastproof.example.com/base"), "shop", "20270101T010114-5530-7b0ce8fd", "ci-é-1"));
    }

    @Test
    void aSpoolThatCannotBeWrittenIsNamed() throws Exception {
        Files.writeString(dir.resolve("file"), "x");
        final Client c = client("", Map.of("FASTPROOF_OFFLINE", "true", "FASTPROOF_SPOOL_DIR", dir.resolve("file").resolve("spool").toString()));
        c.start();
        c.finish(result("r1"), List.of(), false);
        assertEquals(1, c.close("finished").lost());
        assertTrue(log.toString(StandardCharsets.UTF_8).contains("cannot write to"), log.toString());
    }

    @Test
    void anErrorInReportingIsAWarning() {
        final Client c = client("", Map.of("FASTPROOF_OFFLINE", "true"));
        assertFalse(c.quietly(() -> {
            throw new StackOverflowError();
        }));
        c.warnOnce(null, null);
        assertTrue(log.toString(StandardCharsets.UTF_8).contains("reporter error (ignored)"), log.toString());
    }

    @Test
    void attachmentTimeGrowsWithTheSize() {
        assertEquals(1_144_000, Http.attachmentTimeout(512L * 1024 * 1024));
    }
}
