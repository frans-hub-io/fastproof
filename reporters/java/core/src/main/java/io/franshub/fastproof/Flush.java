package io.franshub.fastproof;

import java.nio.file.Path;
import java.util.Map;

/** {@code java -jar fastproof-core.jar flush|list [--spool DIR]}: sends or shows what earlier runs left in the spool. */
public final class Flush {
    private Flush() {
    }

    public static void main(final String[] args) {
        System.exit(run(args, System.getenv(), System.out, System.err));
    }

    static int run(final String[] args, final Map<String, String> env, final java.io.PrintStream out, final java.io.PrintStream err) {
        if (args.length == 0 || !(args[0].equals("flush") || args[0].equals("list"))) {
            err.println("usage: fastproof-core.jar flush|list [--spool DIR] [--timeout SECONDS]");
            return 2;
        }
        String spool = null;
        long timeout = 600;
        for (int i = 1; i < args.length; i++) {
            if (args[i].equals("--spool") && i + 1 < args.length) {
                spool = args[++i];
            } else if (args[i].equals("--timeout") && i + 1 < args.length) {
                timeout = seconds(args[++i]);
            }
        }
        final Map<String, String> merged = new java.util.HashMap<>(env);
        if (spool != null) {
            merged.put("FASTPROOF_SPOOL_DIR", spool);
        }
        final Config cfg = Config.resolve(merged, Path.of("").toAbsolutePath());
        if (args[0].equals("list")) {
            final SpoolFlush.Scan scan = SpoolFlush.scan(cfg.spoolDir, null);
            for (final SpoolFlush.Session s : scan.sessions()) {
                final Map<String, Object> launch = Json.object(s.meta().get("launch"));
                out.println(Safe.printable(s.id(), 300) + "\t" + Safe.printable(s.meta().get("project"), 300) + "\t"
                        + Safe.printable(launch.get("externalId"), 300) + "\t"
                        + (Boolean.TRUE.equals(s.meta().get("ended")) ? "ended" : "interrupted"));
            }
            SpoolFlush.skipLines(cfg.spoolDir, scan.skipped()).forEach(l -> err.println(Safe.printable(l)));
            return 0;
        }
        if (cfg.url.isEmpty()) {
            err.println("FASTPROOF_URL is required");
            return 2;
        }
        final String warning = Safe.plainHttpWarning(cfg.url, cfg.token);
        if (warning != null) {
            err.println(warning);
        }
        final String property = Safe.tokenPropertyWarning();
        if (property != null) {
            err.println(property);
        }
        final long deadline = System.currentTimeMillis() + timeout * 1000;
        final Http http = new Http(cfg);
        http.deadline(deadline);
        final SpoolFlush.Result r = new SpoolFlush(http, cfg).run(cfg.spoolDir, null, deadline, cfg.project);
        out.println("sent " + r.results() + " results from " + r.sessions() + " sessions; " + r.remaining() + " left, " + r.failed() + " rejected");
        for (final String e : r.errors().subList(0, Math.min(5, r.errors().size()))) {
            err.println("  " + Safe.printable(e, 500));
        }
        if (r.foreign() > 0) {
            err.println(r.foreign() + " of the sent sessions were recorded without this token");
        }
        SpoolFlush.skipLines(cfg.spoolDir, r.skipped()).forEach(l -> err.println(Safe.printable(l)));
        return r.remaining() > 0 || !r.skipped().isEmpty() ? 1 : 0;
    }

    private static long seconds(final String v) {
        try {
            return Math.min(Math.max(Long.parseLong(v), 0), 86_400);
        } catch (NumberFormatException e) {
            return 600;
        }
    }
}
