using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;

namespace FransHub.FastProof;

/// <summary>Files of the spool: private to this user, never through a link, never waiting on a special file.</summary>
internal static class PrivateFiles
{
    private const int TypeMask = 0xF000;
    private const int TypeDirectory = 0x4000;
    private const int TypeRegular = 0x8000;
    private const UnixFileMode DirMode = UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute;
    private const UnixFileMode FileMode600 = UnixFileMode.UserRead | UnixFileMode.UserWrite;

    /// <summary>The owner the file system gives to what this process creates; a network share may map it to another id.</summary>
    private static uint? s_mapped;

    /// <summary>What a session directory is called.</summary>
    private static readonly Regex SessionName = new(@"^\d{8}T\d{6}\d*-\d+-[0-9a-f]+$", RegexOptions.CultureInvariant);

    private enum Kind
    {
        Missing,
        Directory,
        Regular,
        Other,
    }

    /// <summary>What a path is, without following a link. <c>Unix</c> is false where owner and mode are not known.</summary>
    private readonly record struct Entry(Kind Kind, bool Unix, int Mode, uint Uid);

    // .NET has no managed call that tells a pipe from a file or names the owner; this is the runtime's own library.
    [DllImport("libSystem.Native", EntryPoint = "SystemNative_LStat")]
    private static extern int LStat([MarshalAs(UnmanagedType.LPUTF8Str)] string path, [Out] byte[] status);

    [DllImport("libSystem.Native", EntryPoint = "SystemNative_GetEUid")]
    private static extern uint GetEUid();

    /// <summary>The native call is used only when it tells what the managed one tells about a directory that always exists.</summary>
    private static readonly Lazy<bool> Native = new(() =>
    {
        if (OperatingSystem.IsWindows())
        {
            return false;
        }
        try
        {
            var b = new byte[512];
            var mode = LStat("/", b) == 0 ? BitConverter.ToInt32(b, 4) : 0;
            GetEUid();
            return (mode & TypeMask) == TypeDirectory && (mode & 0xFFF) == (int)File.GetUnixFileMode("/");
        }
        catch (Exception)
        {
            return false;
        }
    });

    private static Entry Look(string path)
    {
        if (Native.Value)
        {
            try
            {
                // int flags, int mode, uint uid, uint gid, then fields that are not needed.
                var b = new byte[512];
                if (LStat(path, b) != 0)
                {
                    return new Entry(Kind.Missing, true, 0, 0);
                }
                var mode = BitConverter.ToInt32(b, 4);
                var kind = (mode & TypeMask) switch { TypeDirectory => Kind.Directory, TypeRegular => Kind.Regular, _ => Kind.Other };
                return new Entry(kind, true, mode, BitConverter.ToUInt32(b, 8));
            }
            catch (Exception e) when (e is DllNotFoundException or EntryPointNotFoundException)
            {
            }
        }
        var info = new FileInfo(path);
        if ((int)info.Attributes == -1)
        {
            return new Entry(Kind.Missing, false, 0, 0);
        }
        var link = (info.Attributes & FileAttributes.ReparsePoint) != 0;
        var dir = (info.Attributes & FileAttributes.Directory) != 0;
        return new Entry(link ? Kind.Other : dir ? Kind.Directory : Kind.Regular, false, 0, 0);
    }

    private static bool Mine(Entry e) => !e.Unix || e.Uid == GetEUid() || e.Uid == s_mapped;

    /// <summary>The user id of this process; null where it is not known.</summary>
    public static uint? Me => Native.Value ? GetEUid() : null;

    /// <summary>The user id of the owner when <paramref name="path"/> belongs to somebody else.</summary>
    public static uint? OtherOwner(string path)
    {
        var e = Look(path);
        return e.Kind == Kind.Missing || Mine(e) ? null : e.Uid;
    }

    public static bool IsLink(string path)
    {
        try
        {
            return new FileInfo(path).LinkTarget != null;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            return false;
        }
    }

    public static bool IsFile(string path) => Look(path).Kind == Kind.Regular;

    private static bool Trusted(Entry e) => Mine(e) || e.Uid == 0;

    /// <summary>Owned by this user and not writable by others.</summary>
    public static bool IsPrivate(string path)
    {
        var e = Look(path);
        return e.Kind != Kind.Missing && Mine(e) && (!e.Unix || (e.Mode & 0x12) == 0);
    }

    public static bool Exists(string path) => Look(path).Kind != Kind.Missing;

    /// <summary>A directory that is not a link.</summary>
    public static bool IsDir(string path) => Look(path).Kind == Kind.Directory;

    /// <summary>A real directory (not a link) of this user or root.</summary>
    public static bool IsOwnDir(string path)
    {
        var e = Look(path);
        return e.Kind == Kind.Directory && Trusted(e);
    }

    /// <summary>Creates a directory (and missing parents) that only this user can enter; an existing link is refused.</summary>
    public static void CreateDir(string path)
    {
        if (OperatingSystem.IsWindows())
        {
            Directory.CreateDirectory(path);
        }
        else
        {
            Directory.CreateDirectory(path, DirMode);
        }
        if (!IsDir(path))
        {
            throw new IOException($"{path} is a link, not a directory");
        }
    }

    /// <summary>Creates the spool directory; a new one is ignored by git.</summary>
    public static void CreateRoot(string path)
    {
        var isNew = !Exists(path);
        CreateDir(path);
        if (isNew)
        {
            IgnoreInGit(path);
        }
    }

    private static void IgnoreInGit(string root)
    {
        var file = Path.Combine(root, ".gitignore");
        if (Exists(file))
        {
            return;
        }
        try
        {
            using var f = Create(file);
            f.Write(Encoding.UTF8.GetBytes("*\n"));
        }
        catch (IOException) when (Exists(file))
        {
            // another process was first
        }
    }

    /// <summary>Gives an existing spool directory of this user the private mode and its <c>.gitignore</c>. Returns what the
    /// user should know when that is not possible. A directory with other content is left as it is.</summary>
    public static string? TightenRoot(string root)
    {
        try
        {
            var e = Look(root);
            if (OperatingSystem.IsWindows() || !e.Unix || e.Kind != Kind.Directory || !Mine(e))
            {
                return null;
            }
            var open = (e.Mode & 63) != 0;
            foreach (var p in Directory.EnumerateFileSystemEntries(root))
            {
                var name = Path.GetFileName(p);
                if (name is not (".gitignore" or ".staging") && !SessionName.IsMatch(name) && !Exists(Path.Combine(p, "meta.json")))
                {
                    return open ? $"{root} also holds other files and keeps its access rights; give the spool a directory of its own (FASTPROOF_SPOOL_DIR)" : null;
                }
            }
            if (open)
            {
                File.SetUnixFileMode(root, DirMode);
                if ((Look(root).Mode & 63) != 0)
                {
                    throw new IOException("the file system keeps the access rights");
                }
            }
            IgnoreInGit(root);
            return null;
        }
        catch (Exception e)
        {
            return $"cannot make {root} private: {e.Message}; other users may be able to read saved results";
        }
    }

    /// <summary>Creates one new directory that only this user can enter; fails when the name exists.</summary>
    public static void CreateNewDir(string path)
    {
        if (Exists(path))
        {
            throw new IOException($"{path} exists");
        }
        CreateDir(path);
        var e = Look(path);
        if (e.Unix)
        {
            s_mapped = e.Uid;
        }
    }

    private static FileStreamOptions Options(FileMode mode, FileShare share)
    {
        var o = new FileStreamOptions { Mode = mode, Access = FileAccess.Write, Share = share };
        if (!OperatingSystem.IsWindows())
        {
            o.UnixCreateMode = FileMode600;
        }
        return o;
    }

    /// <summary>A new file that only this user can read; fails when the name exists, also as a link.</summary>
    public static FileStream Create(string path) => new(path, Options(FileMode.CreateNew, FileShare.None));

    public static FileStream Append(string path)
    {
        var e = Look(path);
        if (e.Kind is not (Kind.Missing or Kind.Regular))
        {
            throw new IOException("not a regular file");
        }
        return new FileStream(path, Options(FileMode.Append, FileShare.Read));
    }

    /// <summary>Opens a regular file of this user or root without following a link.</summary>
    public static FileStream Open(string path)
    {
        Check(path);
        var fs = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        try
        {
            Check(path);
            return fs;
        }
        catch
        {
            fs.Dispose();
            throw;
        }
    }

    private static void Check(string path)
    {
        var e = Look(path);
        if (e.Kind == Kind.Missing)
        {
            throw new FileNotFoundException("no such file", path);
        }
        if (e.Kind != Kind.Regular)
        {
            throw new IOException("not a regular file");
        }
        if (!Trusted(e))
        {
            throw new IOException("the file belongs to another user");
        }
    }

    /// <summary>The size of a file a test attached, which may be a link to a file; fails for pipes, devices and directories.</summary>
    public static long AttachmentSize(string path)
    {
        var info = new FileInfo(path);
        if (info.LinkTarget != null && info.ResolveLinkTarget(true) is FileInfo target)
        {
            info = target;
        }
        if (Look(info.FullName).Kind is not (Kind.Regular or Kind.Missing))
        {
            throw new IOException("not a regular file");
        }
        return info.Length;
    }

    /// <summary>The text of a file that <see cref="Open"/> accepts, of at most <paramref name="max"/> bytes.</summary>
    public static string Read(string path, long max)
    {
        using var fs = Open(path);
        using var ms = new MemoryStream();
        var buf = new byte[1 << 16];
        for (var n = fs.Read(buf); n > 0; n = fs.Read(buf))
        {
            ms.Write(buf, 0, n);
            if (ms.Length > max)
            {
                throw new IOException($"larger than {max} bytes");
            }
        }
        return Encoding.UTF8.GetString(ms.GetBuffer(), 0, (int)ms.Length);
    }
}
