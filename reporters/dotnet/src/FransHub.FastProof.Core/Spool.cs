using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;

namespace FransHub.FastProof;

internal sealed class BlobRef
{
    public string Sha256 = string.Empty;
    public string Name = string.Empty;
    public string ContentType = string.Empty;
    public long Size;
}

/// <summary>One reporter process's spool session (format v1 of reporters/PROTOCOL.md, shared with the other reporters).</summary>
internal sealed class SpoolSession
{
    public const int SpoolVersion = 1;
    public const string BlobPrefix = "blob:";

    private const string Full = "the limit FASTPROOF_SPOOL_MAX_BYTES is reached";

    private static readonly EnumerationOptions All = new() { RecurseSubdirectories = true, AttributesToSkip = FileAttributes.ReparsePoint };

    private readonly string _root;
    private readonly long _maxBytes;
    private readonly JsonObject _meta;
    private long _used;
    private readonly object _lock = new();

    public SpoolSession(string root, string sessionId, JsonObject meta, long maxBytes)
    {
        _root = root;
        Id = sessionId;
        Dir = Path.Combine(root, sessionId);
        _meta = meta;
        _maxBytes = maxBytes;
        _used = Directory.Exists(root) ? DirSize(root) : 0;
    }

    public string Id { get; }
    public string Dir { get; }
    public bool Opened { get; private set; }
    public int DroppedResults { get; private set; }
    public int DroppedBlobs { get; private set; }
    public int WrittenResults { get; private set; }

    /// <summary>Why nothing could be written, for the log.</summary>
    public string Error { get; private set; } = string.Empty;

    /// <summary>Bytes below <paramref name="path"/>; links are not followed.</summary>
    public static long DirSize(string path)
    {
        long total = 0;
        try
        {
            foreach (var f in new DirectoryInfo(path).EnumerateFiles("*", All))
            {
                total += f.Length;
            }
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
        }
        return total;
    }

    /// <summary>
    /// A new temp file next to <paramref name="path"/>: an unpredictable name, created exclusively
    /// (an existing file or link fails), so a link planted in a session cannot redirect the write.
    /// </summary>
    internal static FileStream NewTemp(string path, out string tmp)
    {
        tmp = $"{path}.{Environment.ProcessId}.{Convert.ToHexString(RandomNumberGenerator.GetBytes(8)).ToLowerInvariant()}.tmp";
        return PrivateFiles.Create(tmp);
    }

    public static void WriteAtomic(string path, string data)
    {
        string tmp;
        using (var f = NewTemp(path, out tmp))
        {
            var bytes = new UTF8Encoding(false).GetBytes(data);
            f.Write(bytes, 0, bytes.Length);
        }
        try
        {
            File.Move(tmp, path, true);
        }
        catch
        {
            File.Delete(tmp);
            throw;
        }
    }

    private bool Open()
    {
        if (Opened)
        {
            return true;
        }
        try
        {
            PrivateFiles.CreateRoot(_root);
            PrivateFiles.CreateNewDir(Dir);
            PrivateFiles.CreateNewDir(Path.Combine(Dir, "blobs"));
            WriteAtomic(Path.Combine(Dir, "meta.json"), Api.Serialize(_meta));
            Opened = true;
        }
        catch (Exception e)
        {
            Error = e.Message;
            return false;
        }
        return true;
    }

    /// <summary>Fails when the session directory is no longer the one this process made, such as a link put in its place.</summary>
    private void CheckIntact()
    {
        if (!PrivateFiles.IsOwnDir(Dir) || !PrivateFiles.IsOwnDir(Path.Combine(Dir, "blobs")))
        {
            throw new IOException("the session directory was replaced");
        }
    }

    public bool AddBlob(string sha256, long size, bool low, string? path, byte[]? body)
    {
        lock (_lock)
        {
            if (!Open())
            {
                return false;
            }
            var target = Path.Combine(Dir, "blobs", sha256);
            if (File.Exists(target))
            {
                return true;
            }
            var limit = low ? _maxBytes / 2.0 : _maxBytes;
            if (_used + size > limit)
            {
                Error = Full;
                DroppedBlobs++;
                return false;
            }
            string? tmp = null;
            try
            {
                CheckIntact();
                using (var f = NewTemp(target, out var t))
                {
                    tmp = t;
                    if (path != null)
                    {
                        using var src = File.OpenRead(path);
                        src.CopyTo(f);
                    }
                    else
                    {
                        f.Write(body ?? Array.Empty<byte>());
                    }
                }
                File.Move(tmp, target, true);
            }
            catch (Exception e)
            {
                Error = e.Message;
                if (tmp != null)
                {
                    try
                    {
                        File.Delete(tmp);
                    }
                    catch (Exception)
                    {
                    }
                }
                DroppedBlobs++;
                return false;
            }
            _used += size;
            return true;
        }
    }

    public bool Append(JsonObject entry)
    {
        lock (_lock)
        {
            if (!Open())
            {
                DroppedResults++;
                return false;
            }
            var line = Encoding.UTF8.GetBytes(Api.Serialize(entry) + "\n");
            if (_used + line.Length > _maxBytes)
            {
                Error = Full;
                DroppedResults++;
                return false;
            }
            try
            {
                CheckIntact();
                using var fs = PrivateFiles.Append(Path.Combine(Dir, "results.ndjson"));
                fs.Write(line, 0, line.Length);
                fs.Flush(true);
            }
            catch (Exception e)
            {
                Error = e.Message;
                DroppedResults++;
                return false;
            }
            _used += line.Length;
            WrittenResults++;
            return true;
        }
    }

    public void End(string? finish)
    {
        lock (_lock)
        {
            if (!Opened)
            {
                return;
            }
            _meta["ended"] = true;
            if (finish != null)
            {
                _meta["finish"] = finish;
            }
            try
            {
                CheckIntact();
                WriteAtomic(Path.Combine(Dir, "meta.json"), Api.Serialize(_meta));
            }
            catch (Exception e)
            {
                Error = e.Message;
            }
        }
    }
}

internal sealed class FlushResult
{
    public int Sessions;
    public int Results;
    public int Failed;
    public int Remaining;
    public List<string> Errors = new();

    /// <summary>Sessions left alone: the reason for each session id, see <see cref="SpoolFlusher.SkipLines"/>.</summary>
    public SortedDictionary<string, string> Skipped = new(StringComparer.Ordinal);
}

internal static class SpoolFlusher
{
    private const int MaxMetaBytes = 1024 * 1024;
    private const int MaxResultsBytes = 500 * 1024 * 1024;
    private static readonly Regex BlobName = new("^[0-9a-f]{64}$", RegexOptions.CultureInvariant);

    internal static bool IsBlobName(string sha) => BlobName.IsMatch(sha);

    /// <summary>Opens a spooled blob for one upload attempt and checks that its content hashes to its name, so a
    /// planted spool line or a link swapped into <c>blobs/</c> cannot send another file with this run's token.</summary>
    internal static Stream OpenVerified(string path, string sha)
    {
        var fs = PrivateFiles.Open(path);
        try
        {
            var actual = Convert.ToHexString(SHA256.HashData(fs)).ToLowerInvariant();
            if (actual != sha)
            {
                throw new IOException($"the spooled attachment {sha} does not match its hash; skipped");
            }
            fs.Position = 0;
            return fs;
        }
        catch
        {
            fs.Dispose();
            throw;
        }
    }

    private static bool PidAlive(int pid)
    {
        if (pid <= 0)
        {
            return false;
        }
        try
        {
            using var p = Process.GetProcessById(pid);
            return !p.HasExited;
        }
        catch (ArgumentException)
        {
            return false;
        }
        catch (InvalidOperationException)
        {
            return false;
        }
    }

    private static readonly Dictionary<string, string> Reasons = new()
    {
        ["file"] = "a link, a special file or damaged; look at them and remove them",
        ["writable"] = "other users can change them; look at them, then send them with the flush command of another FastProof reporter",
        ["server"] = "recorded for another FASTPROOF_URL, without one or by an older reporter; the flush command of another FastProof reporter sends them",
        ["token"] = "recorded with another token; the flush command of another FastProof reporter sends them",
        ["project"] = "recorded for another project; the flush command of another FastProof reporter without FASTPROOF_PROJECT sends them",
    };

    /// <summary>Sessions that can be sent now (ended, or left by a process that is gone), and those left alone with the reason;
    /// the empty id stands for the whole directory. Links, special files and the files of other users are never read.
    /// <c>Private</c>: the session is this user's and nobody else could write to it.</summary>
    public static (List<(string Id, string Dir, JsonObject Meta, bool Private)> Sessions, SortedDictionary<string, string> Skipped) Scan(string root, string? exclude)
    {
        var o = new List<(string, string, JsonObject, bool)>();
        var skipped = new SortedDictionary<string, string>(StringComparer.Ordinal);
        if (PrivateFiles.IsLink(root))
        {
            skipped[string.Empty] = "link";
            return (o, skipped);
        }
        string[] names;
        try
        {
            names = Directory.GetFileSystemEntries(root).Select(Path.GetFileName).OfType<string>().OrderBy(s => s, StringComparer.Ordinal).ToArray();
        }
        catch (DirectoryNotFoundException)
        {
            return (o, skipped);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            var at = Path.GetFullPath(root); // the closest directory that keeps this user out
            while (!PrivateFiles.Exists(at) && Path.GetDirectoryName(at) is { } parent)
            {
                at = parent;
            }
            skipped[string.Empty] = PrivateFiles.OtherOwner(at) is { } uid ? $"unreadable:{uid}:{at}" : "unreadable";
            return (o, skipped);
        }
        foreach (var name in names)
        {
            if (name == exclude || name.StartsWith('.'))
            {
                continue;
            }
            var d = Path.Combine(root, name);
            if (!PrivateFiles.IsOwnDir(d) || ReadMeta(Path.Combine(d, "meta.json")) is not { } meta)
            {
                if (!NothingRecorded(d))
                {
                    skipped[name] = Reason(d);
                }
                continue;
            }
            var pid = Safe.Number(meta["pid"]) ?? 0;
            var running = !Safe.True(meta["ended"])
                && Safe.Text(meta["host"]) == Environment.MachineName
                && pid != Environment.ProcessId
                && PidAlive(pid);
            if (!running)
            {
                o.Add((name, d, meta, PrivateFiles.IsPrivate(d) && PrivateFiles.IsPrivate(Path.Combine(d, "meta.json"))));
            }
        }
        return (o, skipped);
    }

    /// <summary>Why an entry that cannot be used is left alone.</summary>
    private static string Reason(string path) => PrivateFiles.OtherOwner(path) is { } uid ? $"owner:{uid}" : "file";

    /// <summary>A plain file, or a session that another process is making or removing right now.</summary>
    private static bool NothingRecorded(string d)
    {
        if (!PrivateFiles.Exists(d) || PrivateFiles.IsFile(d))
        {
            return true;
        }
        if (!PrivateFiles.IsDir(d))
        {
            return false;
        }
        try
        {
            return !Directory.EnumerateFileSystemEntries(d).Any(p => Path.GetFileName(p) is "meta.json" or "results.ndjson");
        }
        catch (DirectoryNotFoundException)
        {
            return true;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            return false;
        }
    }

    /// <summary>One line for each reason: how many sessions stay in the spool, why, and what to do.</summary>
    public static List<string> SkipLines(string root, IDictionary<string, string> skipped)
    {
        var o = new List<string>();
        foreach (var g in skipped.GroupBy(kv => kv.Value, kv => kv.Key).OrderBy(g => g.Key, StringComparer.Ordinal))
        {
            var p = g.Key.Split(':', 3);
            var ids = g.ToList();
            var owned = p.Length < 2 ? string.Empty
                : $"owned by user {p[1]}, this is user {PrivateFiles.Me}; run the tests or the flush command of another FastProof reporter as user {p[1]}, "
                    + $"or give the files to this user first (chown -R {PrivateFiles.Me} {(p.Length > 2 ? p[2] : root)})";
            o.Add(p[0] switch
            {
                "link" => $"saved sessions are not sent: {root} is a link; set FASTPROOF_SPOOL_DIR to the real directory",
                "unreadable" => $"saved sessions are not sent: {root} cannot be read: {(owned.Length > 0 ? owned : "check its access rights")}",
                _ => $"{ids.Count} saved session{(ids.Count > 1 ? "s" : string.Empty)} in {root} not sent"
                    + (p[0] == "file" ? $" ({string.Join(", ", ids.Take(3))}{(ids.Count > 3 ? ", ..." : string.Empty)})" : string.Empty)
                    + $": {(p[0] == "owner" ? owned : Reasons[p[0]])}",
            });
        }
        return o;
    }

    private static JsonObject? ReadMeta(string path)
    {
        try
        {
            var meta = JsonNode.Parse(PrivateFiles.Read(path, MaxMetaBytes)) as JsonObject;
            var ok = Safe.Number(meta?["v"]) == SpoolSession.SpoolVersion && Config.ValidProject(Safe.Text(meta?["project"]))
                && Safe.Text(Safe.Member(meta?["launch"], "externalId")) != null;
            return ok ? meta : null;
        }
        catch (Exception e) when (e is IOException or JsonException or UnauthorizedAccessException or ArgumentException)
        {
            return null;
        }
    }

    /// <summary>How many of <paramref name="total"/> lines were sent before.</summary>
    private static int ReadProgress(string path, int total)
    {
        try
        {
            return Math.Clamp(Safe.Number(Safe.Member(JsonNode.Parse(PrivateFiles.Read(path, 4096)), "lines")) ?? 0, 0, total);
        }
        catch (Exception e) when (e is IOException or JsonException or UnauthorizedAccessException or ArgumentException)
        {
            return 0;
        }
    }

    private static void ReplaceBlobIds(JsonNode? node, Dictionary<string, string> ids)
    {
        if (node is not JsonObject obj)
        {
            return;
        }
        if (obj["attachments"] is JsonArray atts)
        {
            var kept = new List<JsonNode>();
            foreach (var a in atts.ToList())
            {
                if (a is not JsonObject)
                {
                    continue;
                }
                var id = Safe.Text(a["id"]) ?? string.Empty;
                if (id.StartsWith(SpoolSession.BlobPrefix, StringComparison.Ordinal))
                {
                    if (!ids.TryGetValue(id.Substring(SpoolSession.BlobPrefix.Length), out var real))
                    {
                        continue;
                    }
                    a["id"] = real;
                }
                kept.Add(a);
            }
            var fresh = new JsonArray();
            foreach (var k in kept)
            {
                fresh.Add(k.DeepClone());
            }
            obj["attachments"] = fresh;
        }
        if (obj["steps"] is JsonArray steps)
        {
            foreach (var s in steps)
            {
                ReplaceBlobIds(s, ids);
            }
        }
    }

    /// <summary>Sends saved sessions. With <paramref name="server"/> (see <see cref="Safe.ServerId"/>) only private sessions
    /// recorded for that server with the token of this run, the rule for sending without being asked; <paramref name="own"/> is the session of
    /// this process.</summary>
    public static FlushResult Flush(Api api, string root, string? exclude, DateTime? deadline, string? project, int batch = 200,
        string? server = null, string? own = null)
    {
        var (sessions, skipped) = Scan(root, exclude);
        var outp = new FlushResult { Skipped = skipped };
        bool Late() => deadline.HasValue && DateTime.UtcNow > deadline.Value;
        foreach (var (id, dir, meta, isPrivate) in sessions)
        {
            if (project != null && Safe.Text(meta["project"]) != project)
            {
                outp.Skipped[id] = "project";
                continue;
            }
            var resultsFile = Path.Combine(dir, "results.ndjson");
            if (server != null && id != own)
            {
                var mac = api.SessionMac(server, Safe.Text(meta["project"])!, id, Safe.Text(Safe.Member(meta["launch"], "externalId"))!);
                var mine = isPrivate && (PrivateFiles.IsPrivate(resultsFile) || !PrivateFiles.Exists(resultsFile));
                var why = PrivateFiles.OtherOwner(dir) != null ? Reason(dir)
                    : !mine ? "writable"
                    : (Safe.Text(meta["server"]) ?? string.Empty) != server ? "server"
                    : (Safe.Text(meta["mac"]) ?? string.Empty) != mac ? "token" : null;
                if (why != null)
                {
                    outp.Skipped[id] = why;
                    continue;
                }
            }
            var lines = new List<string>();
            try
            {
                lines = PrivateFiles.Read(resultsFile, MaxResultsBytes).Split('\n').Where(l => l.Trim().Length > 0).ToList();
            }
            catch (FileNotFoundException)
            {
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException)
            {
                outp.Skipped[id] = Reason(resultsFile);
                outp.Errors.Add($"session {id} not sent: results.ndjson: {e.Message}");
                continue;
            }
            var done = ReadProgress(Path.Combine(dir, "progress.json"), lines.Count);
            if (Late())
            {
                outp.Remaining += lines.Count - done;
                continue;
            }
            try
            {
                var launch = api.StartLaunch((JsonObject)meta["launch"]!.DeepClone(), 2);
                var launchId = launch["id"]!.GetValue<string>();
                var blobIds = new Dictionary<string, string>();
                while (done < lines.Count && !Late())
                {
                    var chunk = lines.Skip(done).Take(batch).ToList();
                    var results = new List<JsonNode>();
                    foreach (var ln in chunk)
                    {
                        JsonObject? e;
                        try
                        {
                            e = JsonNode.Parse(ln) as JsonObject;
                        }
                        catch (Exception x) when (x is JsonException or ArgumentException)
                        {
                            e = null;
                        }
                        if (Safe.Member(e, "result") is not JsonObject result)
                        {
                            outp.Failed++;
                            continue;
                        }
                        foreach (var b in (e!["blobs"] as JsonArray) ?? new JsonArray())
                        {
                            var sha = Safe.Text(Safe.Member(b, "sha256")) ?? string.Empty;
                            if (blobIds.ContainsKey(sha) || !IsBlobName(sha))
                            {
                                continue;
                            }
                            var p = Path.Combine(dir, "blobs", sha);
                            if (!PrivateFiles.IsOwnDir(Path.Combine(dir, "blobs")) || !PrivateFiles.Exists(p))
                            {
                                continue;
                            }
                            JsonObject r;
                            try
                            {
                                r = api.UploadAttachment(launchId, Safe.Text(b!["name"]) ?? "attachment",
                                    Safe.Text(b["contentType"]) ?? "application/octet-stream", null, null, 2,
                                    () => OpenVerified(p, sha), new FileInfo(p).Length);
                            }
                            catch (ApiException x) when (x.Status < 0)
                            {
                                outp.Errors.Add(x.Message);
                                continue;
                            }
                            blobIds[sha] = r["id"]!.GetValue<string>();
                        }
                        ReplaceBlobIds(result, blobIds);
                        results.Add(result.DeepClone());
                    }
                    if (results.Count > 0)
                    {
                        var summary = api.PostResults(launchId, results, 2);
                        outp.Results += summary.Accepted + summary.Duplicates;
                        outp.Failed += summary.Rejected.Count;
                        outp.Errors.AddRange(summary.Rejected.Take(3).Select(r => r.Message));
                    }
                    done += chunk.Count;
                    SpoolSession.WriteAtomic(Path.Combine(dir, "progress.json"), $"{{\"lines\":{done}}}");
                }
                if (done >= lines.Count)
                {
                    if (Safe.True(meta["ended"]) && Safe.Text(meta["finish"]) is "finished" or "interrupted")
                    {
                        api.FinishLaunch(launchId, Safe.Text(meta["finish"])!, 2);
                    }
                    if (Safe.True(meta["ended"]) || Safe.Number(meta["pid"]) != Environment.ProcessId)
                    {
                        try
                        {
                            Directory.Delete(dir, true);
                        }
                        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
                        {
                        }
                    }
                    outp.Sessions++;
                }
                else
                {
                    outp.Remaining += lines.Count - done;
                }
            }
            catch (ApiException e)
            {
                outp.Remaining += lines.Count - done;
                outp.Errors.Add(e.Message);
                if (!e.Fatal)
                {
                    break;
                }
            }
            catch (Exception e)
            {
                // a session of another shape must not stop the others
                outp.Remaining += lines.Count - done;
                outp.Errors.Add(e.Message);
            }
        }
        return outp;
    }
}
