package io.franshub.fastproof.allure;

import java.io.PrintStream;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.Map;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;

/** Checks for what comes from the server or the environment: log lines, addresses, direct upload targets. */
final class Safe {
    private static final int MAX_LINE = 2000;
    private static final Pattern CONTROL = Pattern.compile(
            "[\\x{0}-\\x{1f}\\x{7f}-\\x{9f}\\x{61c}\\x{200e}\\x{200f}\\x{2028}-\\x{202e}\\x{2066}-\\x{2069}]+");
    private static final Pattern AZURE_TEAMCITY = Pattern.compile("##(?=\\[|vso|teamcity)", Pattern.CASE_INSENSITIVE);
    private static final Pattern GITHUB = Pattern.compile("::(?=(?:error|warning|notice|debug|group|endgroup|echo|add-mask|add-matcher"
            + "|remove-matcher|add-path|set-env|set-output|save-state|stop-commands)\\b)", Pattern.CASE_INSENSITIVE);
    private static final Pattern LEADING = Pattern.compile("^\\s*::");
    private static final Pattern SECTION = Pattern.compile("section_(start|end):", Pattern.CASE_INSENSITIVE);
    private static final Pattern ADDRESS = Pattern.compile("^\\s*([A-Za-z][A-Za-z0-9+.-]*)://([^/?#]*)([^?#]*)(.*)$", Pattern.DOTALL);
    private static final Pattern TARGET_HEADER = Pattern.compile("content-type|content-md5|x-amz-[a-z0-9-]{1,100}");
    private static final Pattern TARGET_VALUE = Pattern.compile("[\\x20-\\x7e]{0,2048}");

    /** An address and headers of a direct upload that passed {@link #uploadTarget}. */
    record Target(URI url, Map<String, String> headers) {
    }

    private Safe() {
    }

    /**
     * Text for one line of the CI log: no control or direction characters, and nothing that GitHub, GitLab, Azure
     * Pipelines or TeamCity read as a command.
     */
    static String printable(final Object v) {
        return printable(v, MAX_LINE);
    }

    static String printable(final Object v, final int max) {
        String raw;
        try {
            raw = String.valueOf(v);
        } catch (RuntimeException e) {
            raw = v.getClass().getName();
        }
        String s = CONTROL.matcher(raw.length() > max * 4 ? raw.substring(0, max * 4) : raw).replaceAll(" ");
        s = AZURE_TEAMCITY.matcher(s).replaceAll("# #");
        s = GITHUB.matcher(s).replaceAll(": :");
        s = LEADING.matcher(s).replaceFirst(": :");
        s = SECTION.matcher(s).replaceAll("section_$1 :");
        return s.length() > max ? s.substring(0, max) + "…" : s;
    }

    /** A stream whose {@code println(String)} prints {@link #printable} lines to {@code to}. */
    static PrintStream lines(final PrintStream to) {
        return new PrintStream(to, true) {
            @Override
            public void println(final String line) {
                try {
                    to.println(printable(line));
                } catch (RuntimeException e) {
                    // a message must not fail the tests
                }
            }
        };
    }

    /** An address without user info, query and fragment; other text ({@code git@host:path}) stays as it is. */
    static String cleanUrl(final String v) {
        if (v == null) {
            return null;
        }
        final Matcher m = ADDRESS.matcher(v);
        if (m.matches()) {
            return m.group(1) + "://" + m.group(2).substring(m.group(2).lastIndexOf('@') + 1) + m.group(3);
        }
        return v.replaceFirst("^\\s*[^/@\\s]*:[^/@]*@", "");
    }

    /** The server a spool session was recorded for: a hash, because the spool holds no address. */
    static String serverId(final String url) {
        String id = url.strip();
        final Matcher m = ADDRESS.matcher(id.replaceAll("/+$", ""));
        if (m.matches()) {
            final String scheme = m.group(1).toLowerCase(Locale.ROOT);
            String host = m.group(2).substring(m.group(2).lastIndexOf('@') + 1).toLowerCase(Locale.ROOT);
            final String port = scheme.equals("https") ? ":443" : scheme.equals("http") ? ":80" : "";
            if (!port.isEmpty() && host.endsWith(port)) {
                host = host.substring(0, host.length() - port.length());
            }
            id = scheme + "://" + host + m.group(3) + m.group(4);
        }
        try {
            return HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(id.getBytes(StandardCharsets.UTF_8)));
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    /** Ties a spool session to the token of the run that recorded it; empty without a token. */
    static String sessionMac(final String token, final String server, final String project, final String sessionId, final Object externalId) {
        if (token.isEmpty()) {
            return "";
        }
        try {
            final Mac mac = Mac.getInstance("HmacSHA256");
            mac.init(new SecretKeySpec(token.getBytes(StandardCharsets.UTF_8), "HmacSHA256"));
            final String text = String.join("\n", "fastproof-spool-1", server, project, sessionId, String.valueOf(externalId));
            return HexFormat.of().formatHex(mac.doFinal(text.getBytes(StandardCharsets.UTF_8)));
        } catch (GeneralSecurityException e) {
            throw new IllegalStateException(e);
        }
    }

    /** A warning for a token that other processes can read on the command line, else {@code null}. */
    static String tokenPropertyWarning() {
        final String v = System.getProperty("fastproof.token");
        return v == null || v.isBlank() ? null
                : "the token comes from the system property fastproof.token, and other processes can read a command line; use FASTPROOF_TOKEN or FASTPROOF_TOKEN_FILE";
    }

    /** A warning for a token that would travel over plain {@code http://} to another machine, else {@code null}. */
    static String plainHttpWarning(final String url, final String token) {
        final Matcher m = ADDRESS.matcher(url);
        if (token.isEmpty() || !m.matches() || !m.group(1).equalsIgnoreCase("http")) {
            return null;
        }
        final String host = m.group(2).substring(m.group(2).lastIndexOf('@') + 1).replaceFirst(":\\d*$", "").toLowerCase(Locale.ROOT);
        if (host.equals("localhost") || host.endsWith(".localhost") || host.equals("[::1]") || host.matches("127(\\.\\d{1,3}){3}")) {
            return null;
        }
        return "FASTPROOF_URL starts with http://: the API token and the results are sent unencrypted; use https://";
    }

    /**
     * The address and headers of a direct upload when they are usable: {@code https://} (or {@code http://} when the
     * server itself is configured with it), no user info, and only the headers a signed S3 request needs; else {@code null}.
     */
    static Target uploadTarget(final String server, final String url, final Object headers) {
        final URI u;
        try {
            u = new URI(url);
        } catch (java.net.URISyntaxException e) {
            return null;
        }
        final boolean plain = "http".equalsIgnoreCase(u.getScheme()) && server.strip().toLowerCase(Locale.ROOT).startsWith("http:");
        if (!("https".equalsIgnoreCase(u.getScheme()) || plain) || u.getHost() == null || u.getRawUserInfo() != null) {
            return null;
        }
        if (headers != null && !(headers instanceof Map)) {
            return null;
        }
        final Map<String, String> out = new LinkedHashMap<>();
        for (final Map.Entry<String, Object> h : Json.object(headers).entrySet()) {
            final String name = h.getKey().toLowerCase(Locale.ROOT);
            if (!TARGET_HEADER.matcher(name).matches() || !(h.getValue() instanceof String v) || !TARGET_VALUE.matcher(v).matches()) {
                return null;
            }
            out.put(name, v);
        }
        return new Target(u, out);
    }
}
