using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net;
using System.Text;
using System.Text.Json.Nodes;
using System.Threading;
using System.Threading.Tasks;
using NUnit.Framework;

namespace FransHub.FastProof.Tests;

/// <summary>The client against a server that misbehaves and a spool directory with foreign content.</summary>
[TestFixture]
[NonParallelizable]
public class HostileTests
{
    private const string Token = "test-token-123456";
    private string _dir = string.Empty;
    private readonly ConcurrentQueue<string> _log = new();

    [SetUp]
    public void SetUp()
    {
        _dir = Directory.CreateTempSubdirectory("fp-hostile-").FullName;
        _log.Clear();
    }

    [TearDown]
    public void TearDown()
    {
        try
        {
            Directory.Delete(_dir, true);
        }
        catch (IOException)
        {
        }
    }

    private sealed record Seen(string Method, string Path, Dictionary<string, string> Headers, string Body);

    /// <summary>A server whose answers are made by the test; a handler returns false for the normal answer.</summary>
    private sealed class Hostile : IDisposable
    {
        private readonly HttpListener _listener = new();
        private readonly CancellationTokenSource _end = new();

        public Hostile(Func<Hostile, HttpListenerContext, Seen, bool> handler)
        {
            var port = FreePort();
            Url = $"http://127.0.0.1:{port}";
            _listener.Prefixes.Add(Url + "/");
            _listener.Start();
            _ = Task.Run(async () =>
            {
                while (_listener.IsListening)
                {
                    var ctx = await _listener.GetContextAsync();
                    _ = Task.Factory.StartNew(() => Handle(ctx, handler), TaskCreationOptions.LongRunning);
                }
            });
        }

        public string Url { get; }
        public ConcurrentQueue<Seen> Requests { get; } = new();

        private static int FreePort()
        {
            var l = new System.Net.Sockets.TcpListener(IPAddress.Loopback, 0);
            l.Start();
            var port = ((IPEndPoint)l.LocalEndpoint).Port;
            l.Stop();
            return port;
        }

        private void Handle(HttpListenerContext ctx, Func<Hostile, HttpListenerContext, Seen, bool> handler)
        {
            try
            {
                using var reader = new StreamReader(ctx.Request.InputStream, Encoding.UTF8);
                var body = reader.ReadToEnd();
                var headers = ctx.Request.Headers.AllKeys.ToDictionary(k => k!.ToLowerInvariant(), k => ctx.Request.Headers[k]!);
                var seen = new Seen(ctx.Request.HttpMethod, ctx.Request.Url!.AbsolutePath, headers, body);
                Requests.Enqueue(seen);
                if (!handler(this, ctx, seen))
                {
                    Normal(ctx, seen);
                }
                ctx.Response.Close();
            }
            catch (Exception)
            {
                // the client is gone
            }
        }

        private static void Normal(HttpListenerContext ctx, Seen q)
        {
            _ = q.Path switch
            {
                var p when p.EndsWith("/launches", StringComparison.Ordinal) => Json(ctx, 201, "{\"id\":\"L1\",\"number\":7}"),
                var p when p.EndsWith("/attachments", StringComparison.Ordinal) || p.EndsWith("/complete", StringComparison.Ordinal) => Json(ctx, 201, "{\"id\":\"A1\"}"),
                var p when p.EndsWith("/results", StringComparison.Ordinal) => Json(ctx, 202,
                    $"{{\"accepted\":{q.Body.Split('\n').Count(l => l.Length > 0)},\"duplicates\":0,\"rejected\":[]}}"),
                _ => Json(ctx, 200, "{}"),
            };
        }

        public static bool Json(HttpListenerContext ctx, int status, string body)
        {
            var b = Encoding.UTF8.GetBytes(body);
            ctx.Response.StatusCode = status;
            ctx.Response.ContentLength64 = b.Length;
            ctx.Response.OutputStream.Write(b);
            return true;
        }

        public bool Wait()
        {
            _end.Token.WaitHandle.WaitOne(20_000);
            return true;
        }

        public bool Stream(HttpListenerContext ctx, int chunk, int pauseMs)
        {
            ctx.Response.SendChunked = true;
            var b = Encoding.UTF8.GetBytes(new string(' ', chunk));
            for (var i = 0; i < 4000 && !_end.IsCancellationRequested; i++)
            {
                ctx.Response.OutputStream.Write(b);
                ctx.Response.OutputStream.Flush();
                Thread.Sleep(pauseMs);
            }
            return true;
        }

        public void Dispose()
        {
            _end.Cancel();
            _listener.Close();
        }
    }

    private string Spool => Path.Combine(_dir, "spool");

    private Client NewClient(string url, params (string, string)[] extra)
    {
        var env = new Dictionary<string, string>
        {
            ["FASTPROOF_URL"] = url,
            ["FASTPROOF_PROJECT"] = "shop",
            ["FASTPROOF_TOKEN"] = Token,
            ["FASTPROOF_SPOOL_DIR"] = Spool,
            ["FASTPROOF_FLUSH_TIMEOUT_MS"] = "1500",
            ["FASTPROOF_DIRECT_UPLOAD_MIN_BYTES"] = "1",
        };
        foreach (var (k, v) in extra)
        {
            env[k] = v;
        }
        var cfg = Config.Resolve(null, env, _dir);
        cfg.RequestTimeout = TimeSpan.FromSeconds(60);
        return new Client(cfg, _log.Enqueue);
    }

    private static JsonObject Result(string id) => new()
    {
        ["id"] = id, ["name"] = id, ["fullName"] = "suite > " + id, ["status"] = "failed", ["start"] = 1, ["stop"] = 2, ["retry"] = 0,
    };

    private static List<FileRef> Files() => new() { new FileRef { Name = "shot", ContentType = "application/octet-stream", Body = Encoding.UTF8.GetBytes("attachment bytes") } };

    [TestCase("silent")]
    [TestCase("drip")]
    [TestCase("endless")]
    [TestCase("wait")]
    [TestCase("results")]
    public void AnswersCannotHoldTheEndOfTheRun(string kind)
    {
        using var srv = new Hostile((s, ctx, q) =>
        {
            switch (kind)
            {
                case "silent": return s.Wait();
                case "drip": return s.Stream(ctx, 1, 50);
                case "endless": return s.Stream(ctx, 1 << 20, 0);
                case "wait":
                    ctx.Response.AddHeader("Retry-After", "60");
                    return Hostile.Json(ctx, 503, "{}");
                default: return q.Path.EndsWith("/results", StringComparison.Ordinal) && s.Wait();
            }
        });
        var c = NewClient(srv.Url);
        c.Start();
        c.Finish(Result("r1"), kind == "results" ? new List<FileRef>() : Files(), false, null);
        Thread.Sleep(300);
        var watch = Stopwatch.StartNew();
        var sum = c.Close();
        Assert.Multiple(() =>
        {
            Assert.That(watch.Elapsed.TotalSeconds, Is.LessThan(5));
            Assert.That(sum.Spooled, Is.EqualTo(1));
            Assert.That(sum.Lost, Is.EqualTo(0));
            Assert.That(File.ReadAllLines(Path.Combine(Spool, c.SessionId, "results.ndjson")), Has.Length.EqualTo(1));
        });
    }

    [Test]
    public void OneAnswerCannotFillTheMemory()
    {
        using var srv = new Hostile((s, ctx, _) => s.Stream(ctx, 1 << 20, 0));
        var r = new Api(srv.Url, Token, "shop", TimeSpan.FromSeconds(30)).Request(System.Net.Http.HttpMethod.Post, "/x");
        Assert.That(r.Status, Is.EqualTo(0));
        Assert.That(r.Error, Is.Not.EqualTo("timed out"));
    }

    [TestCase("{\"accepted\":\"many\",\"duplicates\":null,\"rejected\":[null,5,{\"index\":\"x\",\"message\":7}]}")]
    [TestCase("{\"accepted\":1,\"accepted\":2}")]
    [TestCase("[[[[")]
    [TestCase("<html>")]
    public void AnswersOfOtherTypesDoNotBreakTheRun(string summary)
    {
        using var srv = new Hostile((_, ctx, q) =>
            q.Path.EndsWith("/results", StringComparison.Ordinal) ? Hostile.Json(ctx, 202, summary)
            : q.Path.EndsWith("/launches", StringComparison.Ordinal) && Hostile.Json(ctx, 201, "{\"id\":\"L1\",\"number\":\"7\\n::error::x\"}"));
        var c = NewClient(srv.Url);
        c.Start();
        c.Finish(Result("r1"), new List<FileRef>(), true, null);
        var sum = c.Close();
        Assert.That(sum.Sent, Is.EqualTo(1));
        Assert.That(sum.LaunchNumber, Is.Null);
        Assert.That(_log.Any(l => l.Contains("::error") || l.Contains("reporting error")), Is.False, string.Join("\n", _log));
    }

    [Test]
    public void ServerTextIsPrintedWithoutCommands()
    {
        const string Message = "bad\\n::error file=a::x\\r\\n##vso[task.setvariable]y \\u001b[31m##teamcity[x] section_start:1:a";
        using var srv = new Hostile((_, ctx, _) => Hostile.Json(ctx, 400, $"{{\"message\":\"{Message}\"}}"));
        var c = NewClient(srv.Url);
        c.Start();
        c.Finish(Result("r1"), new List<FileRef>(), true, null);
        c.Close();
        Assert.That(_log, Is.Not.Empty);
        foreach (var l in _log)
        {
            Assert.That(l.Any(char.IsControl), Is.False, l);
            foreach (var word in new[] { "::error", "##vso", "##teamcity", "section_start:" })
            {
                Assert.That(l, Does.Not.Contain(word));
            }
        }
    }

    private static bool Ask(HttpListenerContext ctx, Seen q, JsonObject target)
    {
        if (!q.Path.EndsWith("/attachments/direct", StringComparison.Ordinal))
        {
            return false;
        }
        var item = (JsonObject)target.DeepClone();
        item["sha256"] = "x";
        item["status"] = "upload";
        item["uploadId"] = "u1";
        return Hostile.Json(ctx, 200, new JsonObject { ["items"] = new JsonArray(item) }.ToJsonString());
    }

    private int Upload(Hostile srv)
    {
        var c = NewClient(srv.Url, ("FASTPROOF_FLUSH_TIMEOUT_MS", "4000"));
        c.Start(false);
        c.Finish(Result("r1"), Files(), false, null);
        return c.Close().Sent;
    }

    [Test]
    public void DirectUploadSendsTheSignedHeadersWithoutTheToken()
    {
        using var store = new Hostile((_, ctx, _) => Hostile.Json(ctx, 200, "ok"));
        var target = new JsonObject
        {
            ["url"] = store.Url + "/b/k?sig=1",
            ["headers"] = new JsonObject { ["Content-Type"] = "application/octet-stream", ["x-amz-checksum-sha256"] = "YWJj" },
        };
        using var srv = new Hostile((_, ctx, q) => Ask(ctx, q, target));
        Assert.That(Upload(srv), Is.EqualTo(1));
        Assert.That(store.Requests, Has.Count.EqualTo(1));
        var put = store.Requests.First();
        Assert.That(put.Body, Is.EqualTo("attachment bytes"));
        Assert.That(put.Headers.ContainsKey("authorization"), Is.False);
        Assert.That(put.Headers["x-amz-checksum-sha256"], Is.EqualTo("YWJj"));
    }

    [Test]
    public void OtherTargetsAndRedirectsGoThroughTheServer()
    {
        using var other = new Hostile((_, ctx, _) => Hostile.Json(ctx, 200, "ok"));
        using var redirect = new Hostile((_, ctx, _) =>
        {
            ctx.Response.AddHeader("Location", other.Url + "/after");
            return Hostile.Json(ctx, 307, string.Empty);
        });
        var targets = new[]
        {
            new JsonObject { ["url"] = "file:///etc/hostname", ["headers"] = new JsonObject() },
            new JsonObject { ["url"] = other.Url + "/x", ["headers"] = new JsonObject { ["authorization"] = "Basic eDp5" } },
            new JsonObject { ["url"] = other.Url + "/x", ["headers"] = new JsonObject { ["x-other"] = "1" } },
            new JsonObject { ["url"] = other.Url + "/x", ["headers"] = new JsonObject { ["content-type"] = "a\r\nx-b: c" } },
            new JsonObject { ["url"] = other.Url + "/x", ["headers"] = new JsonObject { ["content-type"] = 5 } },
            new JsonObject { ["url"] = other.Url + "/x", ["headers"] = "none" },
            new JsonObject { ["url"] = redirect.Url + "/x", ["headers"] = new JsonObject() },
        };
        foreach (var t in targets)
        {
            using var srv = new Hostile((_, ctx, q) => Ask(ctx, q, t));
            Assert.That(Upload(srv), Is.EqualTo(1), t.ToJsonString());
            Assert.That(srv.Requests.Any(q => q.Path.EndsWith("/attachments", StringComparison.Ordinal)), Is.True, t.ToJsonString());
        }
        Assert.That(other.Requests, Is.Empty);
    }

    [Test]
    public void UploadTargetRules()
    {
        Assert.That(Safe.UploadTarget("https://fp.example.com", "https://s3.example.com/k", null), Is.Not.Null);
        Assert.That(Safe.UploadTarget("http://fp.example.com", "http://s3.example.com/k", new JsonObject()), Is.Not.Null);
        Assert.That(Safe.UploadTarget("https://fp.example.com", "http://s3.example.com/k", null), Is.Null);
        Assert.That(Safe.UploadTarget("https://fp.example.com", "https://u:p@s3.example.com/k", null), Is.Null);
        Assert.That(Safe.UploadTarget("http://fp.example.com", "ftp://s3.example.com/k", null), Is.Null);
    }

    [Test]
    [Platform(Exclude = "Win")]
    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    public void SpoolIsPrivateAndIgnoredByGit()
    {
        var c = NewClient(string.Empty, ("FASTPROOF_OFFLINE", "true"));
        c.Finish(Result("r1"), Files(), false, null);
        Assert.That(c.Close().Spooled, Is.EqualTo(1));
        var all = Directory.EnumerateFileSystemEntries(Spool, "*", SearchOption.AllDirectories).Append(Spool).ToList();
        Assert.That(all, Has.Count.EqualTo(7));
        foreach (var p in all)
        {
            Assert.That((int)File.GetUnixFileMode(p) & 63, Is.EqualTo(0), p);
        }
        Assert.That(File.ReadAllText(Path.Combine(Spool, ".gitignore")), Is.EqualTo("*\n"));
    }

    [Test]
    public void SpoolIsNotWrittenOrReadThroughALink()
    {
        var elsewhere = Directory.CreateDirectory(Path.Combine(_dir, "elsewhere")).FullName;
        Directory.CreateSymbolicLink(Spool, elsewhere);
        var c = NewClient(string.Empty, ("FASTPROOF_OFFLINE", "true"));
        c.Finish(Result("r1"), new List<FileRef>(), false, null);
        Assert.That(c.Close().Lost, Is.GreaterThanOrEqualTo(1));
        Assert.That(string.Join("\n", _log), Does.Contain("is a link"));
        Assert.That(Directory.EnumerateFileSystemEntries(elsewhere), Is.Empty);
        Plant(elsewhere, "a", null);
        var (sessions, skipped) = SpoolFlusher.Scan(Spool, null);
        Assert.That(sessions, Is.Empty);
        Assert.That(SpoolFlusher.SkipLines(Spool, skipped), Is.EqualTo(new[] { $"saved sessions are not sent: {Spool} is a link; set FASTPROOF_SPOOL_DIR to the real directory" }));
    }

    private static string Plant(string root, string id, JsonObject? extra, string? lines = null)
    {
        var d = Path.Combine(root, id);
        Directory.CreateDirectory(Path.Combine(d, "blobs"));
        var meta = new JsonObject
        {
            ["v"] = 1, ["reporter"] = "dotnet/0.1.0", ["project"] = "shop", ["launch"] = new JsonObject { ["externalId"] = "ext-" + id, ["name"] = id },
            ["pid"] = 1, ["host"] = "elsewhere", ["ended"] = true,
        };
        foreach (var kv in extra ?? new JsonObject())
        {
            meta[kv.Key] = kv.Value?.DeepClone();
        }
        File.WriteAllText(Path.Combine(d, "meta.json"), meta.ToJsonString());
        File.WriteAllText(Path.Combine(d, "results.ndjson"), lines ?? new JsonObject { ["v"] = 1, ["result"] = Result(id), ["blobs"] = new JsonArray() }.ToJsonString() + "\n");
        return d;
    }

    private static void Fifo(string path)
    {
        File.Delete(path);
        using var p = Process.Start("mkfifo", path);
        p.WaitForExit();
        Assert.That(p.ExitCode, Is.EqualTo(0));
    }

    [Test]
    [Platform(Exclude = "Win")]
    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    public void ARunSendsOnlySessionsOfThisUserServerAndProject()
    {
        using var srv = new Hostile((_, _, _) => false);
        var server = Safe.ServerId(srv.Url);
        Plant(Spool, "good", new JsonObject { ["server"] = server, ["mac"] = Safe.SessionMac(Token, server, "shop", "good", "ext-good") });
        Plant(Spool, "othertoken", new JsonObject { ["server"] = server, ["mac"] = Safe.SessionMac("another-token", server, "shop", "othertoken", "ext-othertoken") });
        Plant(Spool, "noserver", null);
        Plant(Spool, "otherserver", new JsonObject { ["server"] = Safe.ServerId("https://other.example.com") });
        Plant(Spool, "otherproject", new JsonObject { ["server"] = server, ["project"] = "demo" });
        var writable = Plant(Spool, "writable", new JsonObject { ["server"] = server });
        File.SetUnixFileMode(writable, (UnixFileMode)511);
        var c = NewClient(srv.Url, ("FASTPROOF_FLUSH_TIMEOUT_MS", "4000"));
        c.Start();
        c.Close();
        var sent = srv.Requests.Where(q => q.Path.EndsWith("/launches", StringComparison.Ordinal))
            .Select(q => JsonNode.Parse(q.Body)!["externalId"]!.GetValue<string>()).Where(e => e.StartsWith("ext-", StringComparison.Ordinal));
        Assert.That(sent, Is.EqualTo(new[] { "ext-good" }));
        foreach (var line in new[] { "2 saved sessions in {0} not sent: recorded for another FASTPROOF_URL", "1 saved session in {0} not sent: recorded with another token",
            "1 saved session in {0} not sent: recorded for another project", "1 saved session in {0} not sent: other users can change them" })
        {
            Assert.That(string.Join("\n", _log), Does.Contain(string.Format(line, Spool)));
        }
    }

    [Test]
    [Platform(Exclude = "Win")]
    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    public void SpecialFilesLinksAndBrokenSessions()
    {
        var secret = Path.Combine(_dir, "secret");
        File.WriteAllText(secret, new JsonObject { ["v"] = 1, ["result"] = Result("leak"), ["blobs"] = new JsonArray() }.ToJsonString() + "\n");
        Fifo(Path.Combine(Plant(Spool, "fifo-meta", null), "meta.json"));
        Fifo(Path.Combine(Plant(Spool, "fifo-results", null), "results.ndjson"));
        Fifo(Path.Combine(Plant(Spool, "fifo-progress", null), "progress.json"));
        var linked = Path.Combine(Plant(Spool, "link-results", null), "results.ndjson");
        File.Delete(linked);
        File.CreateSymbolicLink(linked, secret);
        Directory.CreateSymbolicLink(Path.Combine(Spool, "link-session"), Plant(Path.Combine(_dir, "far"), "far", null));
        foreach (var (id, text) in new[] { ("null", "null"), ("list", "[]"), ("deep", new string('[', 200_000)), ("nolaunch", "{\"v\":1,\"project\":\"shop\"}"), ("twice", "{\"v\":1,\"v\":1}") })
        {
            File.WriteAllText(Path.Combine(Plant(Spool, "bad-" + id, null), "meta.json"), text);
        }
        File.WriteAllText(Path.Combine(Plant(Spool, "negative", null), "progress.json"), "{\"lines\": -5}");
        Plant(Spool, "odd-lines", null, "5\nnull\n{\"blobs\": 3}\n{\"result\": {\"attachments\": 4}}\n" + new string('[', 200_000) + "\n");
        const string Sha = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";
        var away = Directory.CreateDirectory(Path.Combine(_dir, "away")).FullName;
        File.WriteAllText(Path.Combine(away, Sha), "x");
        var blobs = Path.Combine(Plant(Spool, "link-blobs", null, "{\"v\":1,\"result\":{\"id\":\"lb\",\"name\":\"lb\"},\"blobs\":[{\"sha256\":\"" + Sha
            + "\",\"name\":\"x\",\"contentType\":\"a/b\",\"size\":1}]}\n"), "blobs");
        Directory.Delete(blobs);
        Directory.CreateSymbolicLink(blobs, away);
        using var srv = new Hostile((_, _, _) => false);
        var r = SpoolFlusher.Flush(new Api(srv.Url, Token, "shop", TimeSpan.FromSeconds(5)), Spool, null, null, "shop");
        var bodies = string.Join("\n", srv.Requests.Select(q => q.Body));
        Assert.That(bodies, Does.Not.Contain("leak").And.Not.Contain("ext-far"));
        Assert.That(srv.Requests.Any(q => q.Path.EndsWith("/attachments", StringComparison.Ordinal)), Is.False);
        foreach (var id in new[] { "negative", "fifo-progress", "lb" })
        {
            Assert.That(bodies, Does.Contain($"\"id\":\"{id}\""));
        }
        Assert.That(File.Exists(linked), Is.True);
        Assert.That(r.Skipped.Values.Distinct(), Is.EqualTo(new[] { "file" }));
        Assert.That(r.Skipped.Keys, Is.EquivalentTo(new[] { "fifo-meta", "fifo-results", "link-results", "link-session", "bad-null", "bad-list", "bad-deep", "bad-nolaunch", "bad-twice" }));
    }

    [Test]
    [Platform(Exclude = "Win")]
    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    public void AttachmentsThatAreNotFilesAreLeftOut()
    {
        var pipe = Path.Combine(_dir, "pipe");
        Fifo(pipe);
        using var srv = new Hostile((_, _, _) => false);
        var c = NewClient(srv.Url);
        c.Start();
        c.Finish(Result("r1"), new List<FileRef> { new() { Name = "p", ContentType = "text/plain", Path = pipe } }, false, null);
        Assert.That(c.Close().Sent, Is.EqualTo(1));
    }

    [Test]
    public void PrintableText()
    {
        Assert.Multiple(() =>
        {
            Assert.That(Safe.Printable("a\r\n::error::b"), Is.EqualTo("a : :error::b"));
            Assert.That(Safe.Printable("::set-output name=x::1"), Is.EqualTo(": :set-output name=x::1"));
            Assert.That(Safe.Printable("tests/a.py::TestX::test_y [1]"), Is.EqualTo("tests/a.py::TestX::test_y [1]"));
            Assert.That(Safe.Printable("##[error]x ##vso[y] ##teamcity[z]"), Is.EqualTo("# #[error]x # #vso[y] # #teamcity[z]"));
            Assert.That(Safe.Printable("a\u202eb\u009bc\u2028d"), Is.EqualTo("a b c d"));
            Assert.That(Safe.Printable(new string('x', 5000)), Has.Length.EqualTo(2001));
        });
    }

    [Test]
    public void AddressesAreSentWithoutUserInfo()
    {
        Assert.Multiple(() =>
        {
            Assert.That(Safe.CleanUrl("https://ci:s3cret@git.example.com/a/b.git?token=x#y"), Is.EqualTo("https://git.example.com/a/b.git"));
            Assert.That(Safe.CleanUrl("https://a@b:c@git.example.com/a"), Is.EqualTo("https://git.example.com/a"));
            Assert.That(Safe.CleanUrl("git@git.example.com:a/b.git"), Is.EqualTo("git@git.example.com:a/b.git"));
            Assert.That(Safe.CleanUrl("ci:s3cret@git.example.com:a/b.git"), Is.EqualTo("git.example.com:a/b.git"));
        });
        var ci = CiDetector.Detect(new Dictionary<string, string>
        {
            ["JENKINS_URL"] = "x", ["JOB_NAME"] = "j", ["BUILD_NUMBER"] = "1",
            ["BUILD_URL"] = "https://u:p@ci.example.com/job/1/", ["GIT_URL"] = "https://u:p@git.example.com/a/b",
        })!;
        Assert.That(ci.Ci!["url"]!.GetValue<string>(), Is.EqualTo("https://ci.example.com/job/1/"));
        Assert.That(ci.Vcs!["repository"]!.GetValue<string>(), Is.EqualTo("https://git.example.com/a/b"));
    }

    [Test]
    public void PlainHttpIsNamedExceptForThisMachine()
    {
        Assert.That(Safe.PlainHttpWarning("http://fp.example.com", Token), Is.Not.Null);
        foreach (var u in new[] { "https://fp.example.com", "http://localhost:8080", "http://127.0.0.1:1", "http://[::1]:1" })
        {
            Assert.That(Safe.PlainHttpWarning(u, Token), Is.Null, u);
        }
        Assert.That(Safe.PlainHttpWarning("http://fp.example.com", string.Empty), Is.Null);
    }

    private sealed class EndedTestWriter : StringWriter
    {
        public bool Ended { get; set; }

        public override void WriteLine(string? value)
        {
            if (Ended)
            {
                throw new InvalidOperationException("There is no currently active test.");
            }
            base.WriteLine(value);
        }
    }

    [Test]
    public void LinesGoToTheConsoleOfTheMomentAndAClosedOneEndsNothing()
    {
        var before = Console.Error;
        using var first = new EndedTestWriter();
        using var second = new EndedTestWriter();
        try
        {
            Console.SetError(first);
            var c = new Client(Config.Resolve(null, new Dictionary<string, string> { ["FASTPROOF_OFFLINE"] = "true", ["FASTPROOF_SPOOL_DIR"] = Path.Combine(_dir, "console") }, _dir));
            first.Ended = true;
            Console.SetError(second);
            c.WarnOnce("one", "first line");
            Assert.That(second.ToString(), Does.Contain("[fastproof] first line"));
            second.Ended = true;
            Assert.DoesNotThrow(() => c.WarnOnce("two", "second line"));
            Assert.DoesNotThrow(() => ReporterSession.ReportIgnored(new InvalidOperationException("x")));
        }
        finally
        {
            Console.SetError(before);
        }
    }

    [Test]
    public void SessionMacIsTheSameInEveryReporter()
    {
        var server = Safe.ServerId("https://fastproof.example.com/base");
        Assert.That(Safe.SessionMac("fp_example-token", server, "shop", "20270101T010114-5530-7b0ce8fd", "ci-é-1"),
            Is.EqualTo("fc47033ff89fa57cae50125acad23f53cb0d20bd9cb96612d7d4e13baea14cd2"));
        Assert.That(Safe.SessionMac(string.Empty, server, "shop", "s", "e"), Is.Empty);
    }

    [Test]
    public void AttachmentTimeGrowsWithTheSize()
    {
        Assert.That(Api.AttachmentTimeout(0), Is.EqualTo(TimeSpan.FromSeconds(120)));
        Assert.That(Api.AttachmentTimeout(512L * 1024 * 1024), Is.EqualTo(TimeSpan.FromSeconds(1144)));
    }

    [Test]
    public void SessionsLeftInTheSpoolAreNamed()
    {
        var lines = SpoolFlusher.SkipLines("/data/spool", new Dictionary<string, string> { ["a"] = "owner:4242", ["b"] = "owner:4242", ["c"] = "file" });
        Assert.That(lines, Has.Count.EqualTo(2));
        Assert.That(lines[0], Does.StartWith("1 saved session in /data/spool not sent (c): a link"));
        Assert.That(lines[1], Does.StartWith("2 saved sessions in /data/spool not sent: owned by user 4242, this is user ").And.Contain("as user 4242"));
    }

    [Test]
    [Platform(Exclude = "Win")]
    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    public void AnExistingSpoolDirectoryBecomesPrivate()
    {
        const UnixFileMode Open = (UnixFileMode)493;
        Directory.CreateDirectory(Path.Combine(Spool, "20270101T000000-1-ab"));
        File.SetUnixFileMode(Spool, Open);
        NewClient(string.Empty, ("FASTPROOF_OFFLINE", "true")).Start();
        Assert.That((int)File.GetUnixFileMode(Spool) & 63, Is.EqualTo(0));
        Assert.That(File.ReadAllText(Path.Combine(Spool, ".gitignore")), Is.EqualTo("*\n"));
        Assert.That(_log, Is.Empty);

        File.SetUnixFileMode(Spool, Open);
        File.WriteAllText(Path.Combine(Spool, "notes.txt"), "x");
        NewClient(string.Empty, ("FASTPROOF_OFFLINE", "true")).Start();
        Assert.That(File.GetUnixFileMode(Spool), Is.EqualTo(Open));
        Assert.That(string.Join("\n", _log), Does.Contain("also holds other files"));
    }

    [Test]
    public void ASpoolThatCannotBeWrittenIsNamed()
    {
        var file = Path.Combine(_dir, "file");
        File.WriteAllText(file, "x");
        var c = NewClient(string.Empty, ("FASTPROOF_OFFLINE", "true"), ("FASTPROOF_SPOOL_DIR", Path.Combine(file, "spool")));
        c.Start();
        c.Finish(Result("r1"), new List<FileRef>(), false, null);
        Assert.That(c.Close().Lost, Is.EqualTo(1));
        Assert.That(string.Join("\n", _log), Does.Contain("cannot write to"));
    }

    private sealed class Broken : Exception
    {
        public override string Message => throw new InvalidOperationException("no message");
    }

    [Test]
    public void OddArgumentsDoNotFailATest()
    {
        using var srv = new Hostile((_, _, _) => false);
        var env = new Dictionary<string, string>
        {
            ["FASTPROOF_URL"] = srv.Url, ["FASTPROOF_PROJECT"] = "shop", ["FASTPROOF_TOKEN"] = Token, ["FASTPROOF_SPOOL_DIR"] = Spool, ["FASTPROOF_FLUSH_TIMEOUT_MS"] = "8000",
        };
        var s = ReporterSession.Create(Config.Resolve(null, env, _dir), _log.Enqueue)!;
        try
        {
            var a = s.Begin(new TestDescriptor { Name = "t", FullName = "N.T.t" });
            FastProofContext.Attach(null!, new byte[] { 1 }, null!);
            FastProofContext.Attach("x", new byte[] { 2 }, "not a type\r\nx: y");
            FastProofContext.Attach("x", (byte[])null!);
            FastProofContext.Attach("x", (string)null!);
            FastProofContext.AttachFile(null!);
            FastProofContext.AttachFile("\0");
            FastProofContext.AttachFile(Path.Combine(_dir, "missing"));
            FastProofContext.Log(null!);
            FastProofContext.Log("text", null!);
            FastProofContext.Step(null!, () => { });
            Assert.Throws<Broken>(() => FastProofContext.Step("fails", () => throw new Broken()));
            s.Output(a!, null!);
            s.End(a, new AttemptOutcome { Status = AttemptStatus.Passed });
            var sum = s.Close()!;
            Assert.That(sum.Sent, Is.EqualTo(1), string.Join("\n", _log));
            Assert.That(sum.Lost, Is.EqualTo(0), string.Join("\n", _log));
            Assert.That(sum.Attachments, Is.EqualTo(2), string.Join("\n", _log));
        }
        finally
        {
            ReporterSession.Reset();
        }
    }

    [Test]
    public void ServerIdIsTheSameInEveryReporter() =>
        Assert.That(Safe.ServerId("HTTPS://user:pw@FastProof.Example.com:443/base/"), Is.EqualTo("5e741467c65872ff6c2ed31aabfc78553b5b94e955a1cb2078fb7e34147a7978"));
}
