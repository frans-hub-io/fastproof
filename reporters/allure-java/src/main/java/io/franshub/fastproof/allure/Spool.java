package io.franshub.fastproof.allure;

import java.io.IOException;
import java.net.InetAddress;
import java.nio.charset.StandardCharsets;
import java.nio.channels.Channels;
import java.nio.channels.SeekableByteChannel;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.security.SecureRandom;
import java.time.OffsetDateTime;
import java.time.ZoneOffset;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.stream.Stream;

/** The offline spool (format v1 in reporters/PROTOCOL.md); any FastProof reporter's {@code flush} sends it. */
final class Spool {
    private final Config cfg;
    private final String version;
    private final Path dir;
    private final Map<String, Object> meta = new LinkedHashMap<>();
    private long used;
    private boolean opened;
    private int written;
    private String error = "";

    Spool(final Config cfg, final String version) {
        this.cfg = cfg;
        this.version = version;
        final byte[] rnd = new byte[4];
        new SecureRandom().nextBytes(rnd);
        this.dir = cfg.spoolDir.resolve(Client.stamp() + "-" + ProcessHandle.current().pid() + "-" + HexFormat.of().formatHex(rnd));
    }

    synchronized boolean opened() {
        return opened;
    }

    synchronized int written() {
        return written;
    }

    /** Why nothing could be written, for the log. */
    synchronized String error() {
        return error;
    }

    Path dir() {
        return dir;
    }

    private boolean open() {
        if (opened) {
            return true;
        }
        try {
            PrivateFiles.spoolRoot(cfg.spoolDir);
            PrivateFiles.newDir(dir);
            PrivateFiles.newDir(dir.resolve("blobs"));
            used = size(cfg.spoolDir);
            meta.put("v", 1);
            meta.put("reporter", "allure-java/" + version);
            final String server = cfg.url.isEmpty() ? "" : Safe.serverId(cfg.url);
            final String mac = Safe.sessionMac(cfg.token, server, cfg.project, dir.getFileName().toString(), cfg.launch.get("externalId"));
            if (!server.isEmpty()) {
                meta.put("server", server);
            }
            if (!mac.isEmpty()) {
                meta.put("mac", mac);
            }
            meta.put("project", cfg.project);
            meta.put("launch", cfg.launch);
            meta.put("createdAt", OffsetDateTime.now(ZoneOffset.UTC).toString());
            meta.put("pid", ProcessHandle.current().pid());
            String host = "unknown";
            try {
                host = InetAddress.getLocalHost().getHostName();
            } catch (IOException e) {
                // keep the default
            }
            meta.put("host", host);
            writeMeta();
            opened = true;
            return true;
        } catch (IOException | RuntimeException e) {
            return failed(e);
        }
    }

    private boolean failed(final Exception e) {
        error = e instanceof java.nio.file.FileSystemException ? String.valueOf(e) : String.valueOf(e.getMessage());
        return false;
    }

    /** Fails when the session directory is no longer the one this process made, such as a link put in its place. */
    private void intact() throws IOException {
        if (!PrivateFiles.ownDir(dir) || !PrivateFiles.ownDir(dir.resolve("blobs"))) {
            throw new IOException("the session directory was replaced");
        }
    }

    private void writeMeta() throws IOException {
        replace(dir.resolve("meta.json"), Json.write(meta).getBytes(StandardCharsets.UTF_8), null);
    }

    /**
     * Writes {@code target} (from {@code body}, else a copy of {@code from}) through a new temp file:
     * an unpredictable name, created exclusively, so a file or link planted in a session cannot
     * redirect the write to another file.
     */
    static void replace(final Path target, final byte[] body, final Path from) throws IOException {
        final byte[] rnd = new byte[8];
        new SecureRandom().nextBytes(rnd);
        final Path tmp = target.resolveSibling(target.getFileName() + "." + HexFormat.of().formatHex(rnd) + ".tmp");
        try {
            try (SeekableByteChannel out = PrivateFiles.create(tmp)) {
                if (body != null) {
                    Channels.newOutputStream(out).write(body);
                } else {
                    Files.copy(from, Channels.newOutputStream(out));
                }
            }
            Files.move(tmp, target, StandardCopyOption.REPLACE_EXISTING);
        } catch (IOException e) {
            Files.deleteIfExists(tmp);
            throw e;
        }
    }

    private static long size(final Path root) {
        if (!Files.isDirectory(root)) {
            return 0;
        }
        try (Stream<Path> s = Files.walk(root)) {
            return s.filter(p -> Files.isRegularFile(p, LinkOption.NOFOLLOW_LINKS)).mapToLong(p -> {
                try {
                    return Files.size(p);
                } catch (IOException e) {
                    return 0;
                }
            }).sum();
        } catch (IOException e) {
            return 0;
        }
    }

    synchronized boolean addBlob(final String sha, final long size, final boolean passed, final Path path, final byte[] body) {
        if (!open()) {
            return false;
        }
        final Path target = dir.resolve("blobs").resolve(sha);
        if (Files.exists(target)) {
            return true;
        }
        final long limit = passed ? cfg.spoolMaxBytes / 2 : cfg.spoolMaxBytes;
        if (used + size > limit) {
            error = "the limit FASTPROOF_SPOOL_MAX_BYTES is reached";
            return false;
        }
        try {
            intact();
            replace(target, body, path);
            used += size;
            return true;
        } catch (IOException | RuntimeException e) {
            return failed(e);
        }
    }

    synchronized boolean append(final Map<String, Object> result, final List<Map<String, Object>> blobs) {
        if (!open()) {
            return false;
        }
        final Map<String, Object> line = new LinkedHashMap<>();
        line.put("v", 1);
        line.put("result", result);
        line.put("blobs", blobs);
        final String text = Json.write(line) + "\n";
        if (used + text.length() > cfg.spoolMaxBytes) {
            error = "the limit FASTPROOF_SPOOL_MAX_BYTES is reached";
            return false;
        }
        try {
            intact();
            PrivateFiles.append(dir.resolve("results.ndjson"), text);
            used += text.length();
            written++;
            return true;
        } catch (IOException | RuntimeException e) {
            return failed(e);
        }
    }

    synchronized void end(final String finish) {
        if (!opened) {
            return;
        }
        try {
            meta.put("ended", true);
            if (finish != null) {
                meta.put("finish", finish);
            }
            intact();
            writeMeta();
        } catch (IOException e) {
            // the session stays sendable once its process is gone
        }
    }
}
