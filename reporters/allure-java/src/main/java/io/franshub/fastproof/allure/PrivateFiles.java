package io.franshub.fastproof.allure;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.channels.FileChannel;
import java.nio.channels.SeekableByteChannel;
import java.nio.charset.StandardCharsets;
import java.nio.file.FileAlreadyExistsException;
import java.nio.file.FileSystems;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.nio.file.attribute.BasicFileAttributes;
import java.nio.file.attribute.FileAttribute;
import java.nio.file.attribute.PosixFileAttributeView;
import java.nio.file.attribute.PosixFilePermissions;
import java.util.Objects;
import java.util.Set;
import java.util.regex.Pattern;
import java.util.stream.Stream;

/** Files of the spool: private to this user, never through a link, never waiting on a special file. */
final class PrivateFiles {
    private static final boolean UNIX = FileSystems.getDefault().supportedFileAttributeViews().contains("unix");
    private static final FileAttribute<?>[] DIR = mode("rwx------");
    private static final FileAttribute<?>[] FILE = mode("rw-------");
    /** What a session directory is called. */
    private static final Pattern SESSION_NAME = Pattern.compile("\\d{8}T\\d{6}\\d*-\\d+-[0-9a-f]+");
    private static volatile Integer user;
    /** The owner the file system gives to what this process creates; a network share may map it to another id. */
    private static volatile Integer mapped;

    private PrivateFiles() {
    }

    private static FileAttribute<?>[] mode(final String rwx) {
        return UNIX ? new FileAttribute<?>[] {PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString(rwx))} : new FileAttribute<?>[0];
    }

    private static int uid(final Path p) throws IOException {
        return (Integer) Files.getAttribute(p, "unix:uid", LinkOption.NOFOLLOW_LINKS);
    }

    /**
     * The user id of this process: Java has no call for it. It is the owner of a file this process creates in the
     * temporary directory or, when that cannot be written, of {@code /proc/self} or a file in the home directory.
     */
    private static int user() throws IOException {
        Integer u = user;
        if (u == null) {
            final Path self = Path.of("/proc/self/stat");
            try {
                u = ownerOf(Files.createTempFile("fastproof", null));
            } catch (IOException | RuntimeException e) {
                u = Files.exists(self) ? uid(self) : ownerOf(Files.createTempFile(Path.of(System.getProperty("user.home", ".")), ".fastproof", null));
            }
            user = u;
        }
        return u;
    }

    private static int ownerOf(final Path probe) throws IOException {
        try {
            return uid(probe);
        } finally {
            Files.deleteIfExists(probe);
        }
    }

    private static boolean mine(final Path p) throws IOException {
        final int u = uid(p);
        return Objects.equals(u, mapped) || u == user();
    }

    /** The user id of this process, {@code null} when it is not known. */
    static Integer me() {
        try {
            return UNIX ? user() : null;
        } catch (IOException e) {
            return null;
        }
    }

    /** The user id of the owner when {@code p} belongs to somebody else, else {@code null}. */
    static Integer otherOwner(final Path p) {
        try {
            return !UNIX || mine(p) ? null : Integer.valueOf(uid(p));
        } catch (IOException | RuntimeException e) {
            return null;
        }
    }

    /** Owned by this user and not writable by others. Systems without user ids are not checked. */
    static boolean isPrivate(final Path p) {
        try {
            return !UNIX || mine(p) && ((Integer) Files.getAttribute(p, "unix:mode", LinkOption.NOFOLLOW_LINKS) & 022) == 0;
        } catch (IOException | RuntimeException e) {
            return false;
        }
    }

    private static boolean trusted(final Path p) throws IOException {
        return !UNIX || mine(p) || uid(p) == 0;
    }

    /** A real directory (not a link) of this user or root. */
    static boolean ownDir(final Path p) {
        try {
            return Files.isDirectory(p, LinkOption.NOFOLLOW_LINKS) && trusted(p);
        } catch (IOException | RuntimeException e) {
            return false;
        }
    }

    /** Creates a directory (and missing parents) that only this user can enter; an existing link is refused. */
    static void dir(final Path p) throws IOException {
        Files.createDirectories(p, DIR);
        if (!Files.isDirectory(p, LinkOption.NOFOLLOW_LINKS)) {
            throw new IOException(p + " is a link, not a directory");
        }
    }

    /** Creates the spool directory; a new one is ignored by git. */
    static void spoolRoot(final Path root) throws IOException {
        final boolean isNew = !Files.exists(root, LinkOption.NOFOLLOW_LINKS);
        dir(root);
        if (isNew) {
            ignoreInGit(root);
        }
    }

    private static void ignoreInGit(final Path root) throws IOException {
        try (SeekableByteChannel ch = create(root.resolve(".gitignore"))) {
            ch.write(ByteBuffer.wrap("*\n".getBytes(StandardCharsets.UTF_8)));
        } catch (FileAlreadyExistsException e) {
            // another process was first
        }
    }

    /**
     * Gives an existing spool directory of this user the private mode and its {@code .gitignore}. Returns what the
     * user should know when that is not possible, else {@code null}. A directory with other content is left as it is.
     */
    static String tightenRoot(final Path root) {
        try {
            if (!UNIX || !Files.isDirectory(root, LinkOption.NOFOLLOW_LINKS) || !mine(root)) {
                return null;
            }
            final boolean open = shared(root);
            final boolean only;
            try (Stream<Path> s = Files.list(root)) {
                only = s.allMatch(p -> {
                    final String n = p.getFileName().toString();
                    return n.equals(".gitignore") || n.equals(".staging") || SESSION_NAME.matcher(n).matches()
                            || Files.exists(p.resolve("meta.json"), LinkOption.NOFOLLOW_LINKS);
                });
            }
            if (!only) {
                return open ? root + " also holds other files and keeps its access rights; give the spool a directory of its own (FASTPROOF_SPOOL_DIR)"
                        : null;
            }
            if (open) {
                Files.getFileAttributeView(root, PosixFileAttributeView.class, LinkOption.NOFOLLOW_LINKS)
                        .setPermissions(PosixFilePermissions.fromString("rwx------"));
                if (shared(root)) {
                    throw new IOException("the file system keeps the access rights");
                }
            }
            ignoreInGit(root);
            return null;
        } catch (IOException | RuntimeException e) {
            return "cannot make " + root + " private: " + e + "; other users may be able to read saved results";
        }
    }

    private static boolean shared(final Path p) throws IOException {
        return ((Integer) Files.getAttribute(p, "unix:mode", LinkOption.NOFOLLOW_LINKS) & 077) != 0;
    }

    /** Creates one new directory that only this user can enter; fails when the name exists. */
    static void newDir(final Path p) throws IOException {
        Files.createDirectory(p, DIR);
        if (UNIX) {
            mapped = uid(p);
        }
    }

    /** A new file that only this user can read; fails when the name exists, also as a link. */
    static SeekableByteChannel create(final Path p) throws IOException {
        return Files.newByteChannel(p, Set.of(StandardOpenOption.CREATE_NEW, StandardOpenOption.WRITE), FILE);
    }

    static void append(final Path p, final String text) throws IOException {
        if (Files.exists(p, LinkOption.NOFOLLOW_LINKS) && !Files.isRegularFile(p, LinkOption.NOFOLLOW_LINKS)) {
            throw new IOException("not a regular file");
        }
        try (SeekableByteChannel ch = Files.newByteChannel(p,
                Set.of(StandardOpenOption.CREATE, StandardOpenOption.APPEND, LinkOption.NOFOLLOW_LINKS), FILE)) {
            final ByteBuffer b = ByteBuffer.wrap(text.getBytes(StandardCharsets.UTF_8));
            while (b.hasRemaining()) {
                ch.write(b);
            }
        }
    }

    /** Opens a regular file of this user or root without following a link. */
    static FileChannel open(final Path p) throws IOException {
        final Object before = check(p);
        final FileChannel ch = FileChannel.open(p, StandardOpenOption.READ, LinkOption.NOFOLLOW_LINKS);
        try {
            if (!Objects.equals(before, check(p))) {
                throw new IOException("not the checked file");
            }
            return ch;
        } catch (IOException | RuntimeException e) {
            ch.close();
            throw e;
        }
    }

    private static Object check(final Path p) throws IOException {
        final BasicFileAttributes a = Files.readAttributes(p, BasicFileAttributes.class, LinkOption.NOFOLLOW_LINKS);
        if (!a.isRegularFile()) {
            throw new IOException("not a regular file");
        }
        if (!trusted(p)) {
            throw new IOException("the file belongs to another user");
        }
        return a.fileKey();
    }

    /** The text of a file that {@link #open} accepts, of at most {@code max} bytes. */
    static String read(final Path p, final long max) throws IOException {
        try (FileChannel ch = open(p)) {
            final ByteArrayOutputStream out = new ByteArrayOutputStream();
            final ByteBuffer buf = ByteBuffer.allocate(1 << 16);
            while (ch.read(buf) >= 0) {
                out.write(buf.array(), 0, buf.position());
                buf.clear();
                if (out.size() > max) {
                    throw new IOException("larger than " + max + " bytes");
                }
            }
            return out.toString(StandardCharsets.UTF_8);
        }
    }
}
