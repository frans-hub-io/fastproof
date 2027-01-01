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
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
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
            catch (Exception e) when (e is IOException or UnauthorizedAccessException)
            {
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
            catch (Exception e) when (e is IOException or UnauthorizedAccessException)
            {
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
            catch (Exception e) when (e is IOException or UnauthorizedAccessException)
            {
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

    /// <summary>Sessions of the project left alone because this user did not record them for this server.</summary>
    public int Skipped;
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

    /// <summary>Sessions that can be sent now: ended, or left by a process that is gone. Links, special files and the files
    /// of other users are never read. <c>Private</c>: the session is this user's and nobody else could write to it.</summary>
    public static List<(string Id, string Dir, JsonObject Meta, bool Private)> ListSessions(string root, string? exclude)
    {
        var o = new List<(string, string, JsonObject, bool)>();
        if (!PrivateFiles.IsDir(root))
        {
            return o;
        }
        string[] names;
        try
        {
            names = Directory.GetDirectories(root).Select(Path.GetFileName).OfType<string>().OrderBy(s => s, StringComparer.Ordinal).ToArray();
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            return o;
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
        return o;
    }

    private static JsonObject? ReadMeta(string path)
    {
        try
        {
            var meta = JsonNode.Parse(PrivateFiles.Read(path, MaxMetaBytes)) as JsonObject;
            var ok = Safe.Number(meta?["v"]) == SpoolSession.SpoolVersion && Safe.Text(meta?["project"]) != null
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

    /// <summary>Sends saved sessions. With <paramref name="server"/> (see <see cref="Safe.ServerId"/>) only those that this
    /// user recorded for that server, the rule for sending without being asked; <paramref name="own"/> is the session of
    /// this process.</summary>
    public static FlushResult Flush(Api api, string root, string? exclude, DateTime? deadline, string? project, int batch = 200,
        string? server = null, string? own = null)
    {
        var outp = new FlushResult();
        bool Late() => deadline.HasValue && DateTime.UtcNow > deadline.Value;
        foreach (var (id, dir, meta, isPrivate) in ListSessions(root, exclude))
        {
            if (project != null && Safe.Text(meta["project"]) != project)
            {
                continue;
            }
            var resultsFile = Path.Combine(dir, "results.ndjson");
            if (server != null && id != own && !(isPrivate && Safe.Text(meta["server"]) == server
                && (PrivateFiles.IsPrivate(resultsFile) || !PrivateFiles.Exists(resultsFile))))
            {
                outp.Skipped++;
                continue;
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
                outp.Errors.Add($"session {id} skipped: results.ndjson: {e.Message}");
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
                                    () => OpenVerified(p, sha));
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
