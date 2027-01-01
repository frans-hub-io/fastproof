package io.franshub.fastproof;

import java.io.IOException;
import java.io.UncheckedIOException;
import java.net.InetAddress;
import java.net.http.HttpRequest;
import java.nio.ByteBuffer;
import java.nio.channels.Channels;
import java.nio.channels.FileChannel;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.NoSuchFileException;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashMap;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.regex.Pattern;
import java.util.stream.Stream;

/** Sends spooled sessions (format v1 in reporters/PROTOCOL.md): launch by external id, blobs once per hash, results in batches. */
final class SpoolFlush {
    private static final int BATCH = 200;
    private static final long MAX_META_BYTES = 1024 * 1024;
    private static final long MAX_RESULTS_BYTES = 500L * 1024 * 1024;
    private static final Pattern BLOB_NAME = Pattern.compile("^[0-9a-f]{64}$");

    /** {@code isPrivate}: the session belongs to this user and nobody else could write to it. */
    record Session(String id, Path dir, Map<String, Object> meta, boolean isPrivate) {
    }

    /** {@code skipped}: sessions of the project left alone because this user did not record them for this server. */
    record Result(int sessions, int results, int failed, int remaining, List<String> errors, int skipped) {
    }

    private final Http http;
    private final Config cfg;

    SpoolFlush(final Http http, final Config cfg) {
        this.http = http;
        this.cfg = cfg;
    }

    /**
     * Sessions that can be sent now: ended, or left by a process that is gone. Links, special files and the files of
     * other users are never read.
     */
    static List<Session> list(final Path root, final String exclude) {
        final List<Session> out = new ArrayList<>();
        if (!Files.isDirectory(root, LinkOption.NOFOLLOW_LINKS)) {
            return out;
        }
        final List<Path> dirs = new ArrayList<>();
        try (Stream<Path> s = Files.list(root)) {
            s.filter(PrivateFiles::ownDir).sorted(Comparator.comparing(p -> p.getFileName().toString())).forEach(dirs::add);
        } catch (IOException e) {
            return out;
        }
        final String host = hostName();
        for (final Path d : dirs) {
            final String name = d.getFileName().toString();
            if (name.equals(exclude) || name.startsWith(".")) {
                continue;
            }
            final Map<String, Object> meta;
            try {
                meta = Json.object(Json.parse(PrivateFiles.read(d.resolve("meta.json"), MAX_META_BYTES)));
            } catch (IOException | RuntimeException e) {
                continue;
            }
            if (!(meta.get("v") instanceof Number v) || v.intValue() != 1 || !(meta.get("project") instanceof String)
                    || !(Json.object(meta.get("launch")).get("externalId") instanceof String)) {
                continue;
            }
            final long pid = meta.get("pid") instanceof Number n ? n.longValue() : 0;
            final boolean running = !Boolean.TRUE.equals(meta.get("ended")) && host.equals(meta.get("host"))
                    && pid != ProcessHandle.current().pid() && alive(pid);
            if (!running) {
                out.add(new Session(name, d, meta, PrivateFiles.isPrivate(d) && PrivateFiles.isPrivate(d.resolve("meta.json"))));
            }
        }
        return out;
    }

    private static boolean alive(final long pid) {
        if (pid <= 0) {
            return false;
        }
        final Optional<ProcessHandle> h = ProcessHandle.of(pid);
        return h.isPresent() && h.get().isAlive();
    }

    static String hostName() {
        try {
            return InetAddress.getLocalHost().getHostName();
        } catch (IOException e) {
            return "unknown";
        }
    }

    Result run(final Path root, final String exclude, final long deadlineMs, final String project) {
        return run(root, exclude, deadlineMs, project, null, null);
    }

    /**
     * With {@code server} (see {@link Safe#serverId}) only sessions that this user recorded for that server are sent,
     * the rule for sending without being asked; {@code own} is the session of this process.
     */
    Result run(final Path root, final String exclude, final long deadlineMs, final String project, final String server, final String own) {
        int skipped = 0;
        int sessions = 0;
        int results = 0;
        int failed = 0;
        int remaining = 0;
        final List<String> errors = new ArrayList<>();
        for (final Session s : list(root, exclude)) {
            try {
                final String sessionProject = String.valueOf(s.meta().get("project"));
                if (project != null && !project.isEmpty() && !project.equals(sessionProject)) {
                    continue;
                }
                if (!Config.validProject(sessionProject)) {
                    errors.add("session " + s.id() + ": not a valid project key; skipped");
                    continue;
                }
                final Path resultsFile = s.dir().resolve("results.ndjson");
                if (server != null && !s.id().equals(own) && !(s.isPrivate() && server.equals(s.meta().get("server"))
                        && (PrivateFiles.isPrivate(resultsFile) || Files.notExists(resultsFile, LinkOption.NOFOLLOW_LINKS)))) {
                    skipped++;
                    continue;
                }
                final List<String> lines = new ArrayList<>();
                try {
                    for (final String l : PrivateFiles.read(resultsFile, MAX_RESULTS_BYTES).split("\n")) {
                        if (!l.isBlank()) {
                            lines.add(l);
                        }
                    }
                } catch (NoSuchFileException e) {
                    // an empty session is only cleaned up
                } catch (IOException e) {
                    errors.add("session " + s.id() + " skipped: results.ndjson: " + e.getMessage());
                    continue;
                }
                int done = 0;
                try {
                    final Object p = Json.object(Json.parse(PrivateFiles.read(s.dir().resolve("progress.json"), 4096))).get("lines");
                    done = p instanceof Number n ? Math.min(Math.max(n.intValue(), 0), lines.size()) : 0;
                } catch (IOException | RuntimeException e) {
                    done = 0;
                }
                if (System.currentTimeMillis() > deadlineMs) {
                    remaining += Math.max(0, lines.size() - done);
                    continue;
                }
                final Http.Resp lr = http.post(sessionProject, "", "application/json",
                        HttpRequest.BodyPublishers.ofString(Json.write(s.meta().get("launch"))), Map.of(), 1);
                if (!lr.ok() || !(Json.object(lr.body()).get("id") instanceof String launchId)) {
                    remaining += Math.max(0, lines.size() - done);
                    errors.add("launch: HTTP " + lr.status() + " " + lr.error());
                    if (lr.retryable()) {
                        break;
                    }
                    continue;
                }
                final Map<String, String> blobIds = new HashMap<>();
                boolean stopped = false;
                while (done < lines.size() && System.currentTimeMillis() <= deadlineMs && !stopped) {
                    final List<String> chunk = lines.subList(done, Math.min(lines.size(), done + BATCH));
                    final List<Map<String, Object>> batch = new ArrayList<>();
                    for (final String ln : chunk) {
                        final Map<String, Object> entry = line(ln);
                        if (!(entry.get("result") instanceof Map)) {
                            failed++;
                            continue;
                        }
                        for (final Object b : Json.array(entry.get("blobs"))) {
                            final Map<String, Object> blob = Json.object(b);
                            final String sha = String.valueOf(blob.get("sha256"));
                            if (blobIds.containsKey(sha) || !BLOB_NAME.matcher(sha).matches()) {
                                continue;
                            }
                            final Path file = s.dir().resolve("blobs").resolve(sha);
                            if (!PrivateFiles.ownDir(file.getParent()) || !Files.isRegularFile(file, LinkOption.NOFOLLOW_LINKS)) {
                                continue;
                            }
                            try {
                                final HttpRequest.BodyPublisher verified = verifiedBlob(file, sha);
                                final Http.Resp up = http.post(sessionProject, "/" + Http.segment(launchId) + "/attachments",
                                        String.valueOf(blob.get("contentType")), verified,
                                        Map.of("X-FastProof-Attachment-Name", Client.headerValue(String.valueOf(blob.get("name")))), 2);
                                if (up.ok() && Json.object(up.body()).get("id") instanceof String id) {
                                    blobIds.put(sha, id);
                                } else if (up.retryable()) {
                                    stopped = true;
                                    errors.add("attachment: HTTP " + up.status() + " " + up.error());
                                }
                            } catch (IOException e) {
                                errors.add("attachment: " + e.getMessage());
                            }
                        }
                        if (stopped) {
                            break;
                        }
                        replaceBlobIds(Json.object(entry.get("result")), blobIds);
                        batch.add(Json.object(entry.get("result")));
                    }
                    if (stopped) {
                        break;
                    }
                    if (!batch.isEmpty()) {
                        final StringBuilder body = new StringBuilder();
                        for (final Map<String, Object> r : batch) {
                            body.append(Json.write(r)).append('\n');
                        }
                        final Http.Resp pr = http.post(sessionProject, "/" + Http.segment(launchId) + "/results", "application/x-ndjson",
                                HttpRequest.BodyPublishers.ofString(body.toString()), Map.of(), 2);
                        if (!pr.ok()) {
                            errors.add("results: HTTP " + pr.status() + " " + pr.error());
                            stopped = true;
                            break;
                        }
                        final Map<String, Object> summary = Json.object(pr.body());
                        final int accepted = summary.get("accepted") instanceof Number n ? n.intValue() : 0;
                        final int dup = summary.get("duplicates") instanceof Number n ? n.intValue() : 0;
                        final List<Object> rejected = Json.array(summary.get("rejected"));
                        results += accepted + dup;
                        failed += rejected.size();
                        for (final Object r : rejected.subList(0, Math.min(3, rejected.size()))) {
                            errors.add(String.valueOf(Json.object(r).get("message")));
                        }
                    }
                    done += chunk.size();
                    write(s.dir().resolve("progress.json"), Json.write(Map.of("lines", done)));
                }
                if (!stopped && done >= lines.size()) {
                    if (Boolean.TRUE.equals(s.meta().get("ended")) && s.meta().get("finish") instanceof String finish
                            && (finish.equals("finished") || finish.equals("interrupted"))) {
                        http.post(sessionProject, "/" + Http.segment(launchId) + "/finish", "application/json",
                                HttpRequest.BodyPublishers.ofString(Json.write(Map.of("status", finish))), Map.of(), 2);
                    }
                    delete(s.dir());
                    sessions++;
                } else {
                    remaining += Math.max(0, lines.size() - done);
                }
            } catch (RuntimeException e) {
                errors.add("session " + s.id() + " skipped: " + e);
            }
        }
        return new Result(sessions, results, failed, remaining, errors, skipped);
    }

    /** One spool line; empty when it is not JSON. */
    private static Map<String, Object> line(final String text) {
        try {
            return Json.object(Json.parse(text));
        } catch (RuntimeException e) {
            return Map.of();
        }
    }

    /**
     * A body for a spooled blob that is read without following links and only when its content hashes to its name,
     * checked before the upload and again on the handle each attempt sends, so a planted spool line or a link swapped
     * into {@code blobs/} cannot send another file with this run's token.
     */
    static HttpRequest.BodyPublisher verifiedBlob(final Path file, final String sha) throws IOException {
        final long size;
        try (FileChannel ch = openVerified(file, sha)) {
            size = ch.size();
        }
        return HttpRequest.BodyPublishers.fromPublisher(HttpRequest.BodyPublishers.ofInputStream(() -> {
            try {
                return Channels.newInputStream(openVerified(file, sha));
            } catch (IOException e) {
                throw new UncheckedIOException(e);
            }
        }), size);
    }

    private static FileChannel openVerified(final Path file, final String sha) throws IOException {
        final FileChannel ch = PrivateFiles.open(file);
        try {
            final MessageDigest md = MessageDigest.getInstance("SHA-256");
            final ByteBuffer buf = ByteBuffer.allocate(1 << 16);
            while (ch.read(buf) >= 0) {
                buf.flip();
                md.update(buf);
                buf.clear();
            }
            if (!HexFormat.of().formatHex(md.digest()).equals(sha)) {
                throw new IOException("the spooled attachment " + sha + " does not match its hash; skipped");
            }
            ch.position(0);
            return ch;
        } catch (IOException | RuntimeException | NoSuchAlgorithmException e) {
            ch.close();
            throw e instanceof IOException io ? io : new IOException(e);
        }
    }

    @SuppressWarnings("unchecked")
    private static void replaceBlobIds(final Map<String, Object> node, final Map<String, String> ids) {
        final Object atts = node.get("attachments");
        if (atts instanceof List<?> list) {
            final List<Object> kept = new ArrayList<>();
            for (final Object a : list) {
                final Map<String, Object> m = Json.object(a);
                final String id = String.valueOf(m.get("id"));
                if (id.startsWith("blob:")) {
                    final String real = ids.get(id.substring(5));
                    if (real == null) {
                        continue;
                    }
                    ((Map<String, Object>) a).put("id", real);
                }
                kept.add(a);
            }
            node.put("attachments", kept);
        }
        for (final Object st : Json.array(node.get("steps"))) {
            replaceBlobIds(Json.object(st), ids);
        }
    }

    static void write(final Path p, final String text) {
        try {
            Spool.replace(p, text.getBytes(StandardCharsets.UTF_8), null);
        } catch (IOException e) {
            // progress is only an optimisation: results are idempotent by client id
        }
    }

    private static void delete(final Path dir) {
        try (Stream<Path> s = Files.walk(dir)) {
            s.sorted(Comparator.reverseOrder()).forEach(p -> p.toFile().delete());
        } catch (IOException e) {
            // left for the next run
        }
    }

    static Map<String, Object> summary(final Result r) {
        final Map<String, Object> m = new LinkedHashMap<>();
        m.put("sessions", r.sessions());
        m.put("results", r.results());
        m.put("failed", r.failed());
        m.put("remaining", r.remaining());
        return m;
    }
}
