using System;
using System.Collections.Generic;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;

namespace FransHub.FastProof;

/// <summary>Checks for what comes from the server or the environment: log lines, addresses, direct upload targets.</summary>
internal static class Safe
{
    private const int MaxLine = 2000;
    private const RegexOptions Options = RegexOptions.CultureInvariant | RegexOptions.IgnoreCase;
    private static readonly Regex Control = new("[\\u0000-\\u001f\\u007f-\\u009f\\u061c\\u200e\\u200f\\u2028-\\u202e\\u2066-\\u2069]+", RegexOptions.CultureInvariant);
    private static readonly Regex AzureTeamCity = new(@"##(?=\[|vso|teamcity)", Options);
    private static readonly Regex GitHub = new(
        "::(?=(?:error|warning|notice|debug|group|endgroup|echo|add-mask|add-matcher|remove-matcher|add-path|set-env|set-output|save-state|stop-commands)\\b)", Options);
    private static readonly Regex Leading = new(@"^\s*::", Options);
    private static readonly Regex Section = new("section_(start|end):", Options);
    private static readonly Regex Address = new(@"^\s*([A-Za-z][A-Za-z0-9+.-]*)://([^/?#]*)([^?#]*)(.*)$", RegexOptions.CultureInvariant | RegexOptions.Singleline);
    private static readonly Regex PasswordPrefix = new(@"^\s*[^/@\s]*:[^/@]*@", RegexOptions.CultureInvariant);
    private static readonly Regex TargetHeader = new(@"\A(?:content-type|content-md5|x-amz-[a-z0-9-]{1,100})\z", RegexOptions.CultureInvariant);
    private static readonly Regex TargetValue = new(@"\A[\x20-\x7e]{0,2048}\z", RegexOptions.CultureInvariant);

    /// <summary>Writes a line to the error stream of the moment. Test frameworks replace it for each test, and theirs
    /// may throw when no test runs; the line then goes to the error stream of the process.</summary>
    public static void WriteError(string line)
    {
        try
        {
            Console.Error.WriteLine(line);
        }
        catch (Exception)
        {
            try
            {
                using var raw = Console.OpenStandardError();
                raw.Write(Encoding.UTF8.GetBytes(line + Environment.NewLine));
            }
            catch (Exception)
            {
                // nobody reads the error stream
            }
        }
    }

    /// <summary>The message of an exception; the exceptions of tests may throw here.</summary>
    public static string MessageOf(Exception e)
    {
        try
        {
            return e.Message;
        }
        catch (Exception)
        {
            return e.GetType().Name;
        }
    }

    /// <summary>Text for one line of the CI log: no control or direction characters, and nothing that GitHub, GitLab,
    /// Azure Pipelines or TeamCity read as a command.</summary>
    public static string Printable(string? v, int max = MaxLine)
    {
        var s = v ?? string.Empty;
        s = Control.Replace(s.Length > max * 4 ? s.Substring(0, max * 4) : s, " ");
        s = AzureTeamCity.Replace(s, "# #");
        s = GitHub.Replace(s, ": :");
        s = Leading.Replace(s, ": :");
        s = Section.Replace(s, "section_$1 :");
        return s.Length > max ? s.Substring(0, max) + "…" : s;
    }

    private static string WithoutUserInfo(string authority) => authority.Substring(authority.LastIndexOf('@') + 1);

    /// <summary>An address without user info, query and fragment; other text (<c>git@host:path</c>) stays as it is.</summary>
    public static string? CleanUrl(string? v)
    {
        if (v == null)
        {
            return null;
        }
        var m = Address.Match(v);
        return m.Success ? $"{m.Groups[1].Value}://{WithoutUserInfo(m.Groups[2].Value)}{m.Groups[3].Value}" : PasswordPrefix.Replace(v, string.Empty);
    }

    /// <summary>The server a spool session was recorded for: a hash, because the spool holds no address.</summary>
    public static string ServerId(string url)
    {
        var id = url.Trim();
        var m = Address.Match(id.TrimEnd('/'));
        if (m.Success)
        {
            var scheme = m.Groups[1].Value.ToLowerInvariant();
            var host = WithoutUserInfo(m.Groups[2].Value).ToLowerInvariant();
            var port = scheme switch { "https" => ":443", "http" => ":80", _ => string.Empty };
            if (port.Length > 0 && host.EndsWith(port, StringComparison.Ordinal))
            {
                host = host.Substring(0, host.Length - port.Length);
            }
            id = $"{scheme}://{host}{m.Groups[3].Value}{m.Groups[4].Value}";
        }
        return Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(id))).ToLowerInvariant();
    }

    /// <summary>Ties a spool session to the token of the run that recorded it; empty without a token.</summary>
    public static string SessionMac(string token, string server, string project, string sessionId, string externalId)
    {
        if (token.Length == 0)
        {
            return string.Empty;
        }
        var text = string.Join("\n", "fastproof-spool-1", server, project, sessionId, externalId);
        return Convert.ToHexString(HMACSHA256.HashData(Encoding.UTF8.GetBytes(token), Encoding.UTF8.GetBytes(text))).ToLowerInvariant();
    }

    /// <summary>A warning for a token that would travel over plain <c>http://</c> to another machine.</summary>
    public static string? PlainHttpWarning(string url, string token)
    {
        if (token.Length == 0 || !Uri.TryCreate(url.Trim(), UriKind.Absolute, out var u) || u.Scheme != Uri.UriSchemeHttp || u.IsLoopback
            || u.Host.EndsWith(".localhost", StringComparison.OrdinalIgnoreCase))
        {
            return null;
        }
        return "FASTPROOF_URL starts with http://: the API token and the results are sent unencrypted; use https://";
    }

    /// <summary>The address and headers of a direct upload when they are usable: <c>https://</c> (or <c>http://</c> when
    /// the server itself is configured with it), no user info, and only the headers a signed S3 request needs.</summary>
    public static (Uri Url, Dictionary<string, string> Headers)? UploadTarget(string server, string url, JsonNode? headers)
    {
        if (!Uri.TryCreate(url, UriKind.Absolute, out var u) || u.Host.Length == 0 || u.UserInfo.Length > 0)
        {
            return null;
        }
        var plain = u.Scheme == Uri.UriSchemeHttp && server.Trim().StartsWith("http:", StringComparison.OrdinalIgnoreCase);
        if (u.Scheme != Uri.UriSchemeHttps && !plain)
        {
            return null;
        }
        var o = new Dictionary<string, string>();
        if (headers is not null and not JsonObject)
        {
            return null;
        }
        foreach (var kv in headers as JsonObject ?? new JsonObject())
        {
            var name = kv.Key.ToLowerInvariant();
            if (!TargetHeader.IsMatch(name) || Text(kv.Value) is not { } v || !TargetValue.IsMatch(v))
            {
                return null;
            }
            o[name] = v;
        }
        return (u, o);
    }

    /// <summary>The member of an object; null when <paramref name="node"/> is not an object or has no such member.</summary>
    public static JsonNode? Member(JsonNode? node, string name) => node is JsonObject o ? o[name] : null;

    public static string? Text(JsonNode? node) => node is JsonValue v && v.TryGetValue<string>(out var s) ? s : null;

    public static int? Number(JsonNode? node) => node is JsonValue v && v.TryGetValue<int>(out var n) ? n : null;

    public static bool True(JsonNode? node) => node is JsonValue v && v.TryGetValue<bool>(out var b) && b;
}
