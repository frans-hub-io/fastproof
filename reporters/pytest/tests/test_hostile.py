"""The reporter against a server that misbehaves and a spool directory with foreign content."""

import hashlib
import json
import os
import socket
import stat
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

from pytest_fastproof import api, files
from pytest_fastproof.api import Api
from pytest_fastproof.ci import detect_ci
from pytest_fastproof.client import Client
from pytest_fastproof.config import resolve_config
from pytest_fastproof.__main__ import main
from pytest_fastproof.safe import clean_url, plain_http_warning, printable, server_id, session_mac, upload_target
from pytest_fastproof.spool import flush_spool, list_sessions, scan_sessions, skip_lines

TOKEN = "test-token-abcdef"
CONTROL = [chr(c) for c in [*range(0x20), *range(0x7F, 0xA0)]]


class Hostile:
    """A server whose answers are made by ``handler(request, seen)``."""

    def __init__(self, handler):
        self.seen = []
        outer = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def _any(self):
                n = int(self.headers.get("Content-Length") or 0)
                if self.headers.get("Transfer-Encoding"):
                    body = b""
                    while True:
                        size = int(self.rfile.readline(), 16)
                        body += self.rfile.read(size)
                        self.rfile.readline()
                        if not size:
                            break
                else:
                    body = self.rfile.read(n)
                self.q = {"method": self.command, "path": self.path, "headers": self.headers, "body": body}
                outer.seen.append(self.q)
                try:
                    handler(self)
                except OSError:
                    pass

            do_GET = do_POST = do_PUT = do_PATCH = _any

            def json(self, status, body, **headers):
                raw = json.dumps(body).encode()
                self.send_response(status)
                for k, v in headers.items():
                    self.send_header(k.replace("_", "-"), v)
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.srv.daemon_threads = True
        self.url = f"http://127.0.0.1:{self.srv.server_address[1]}"
        threading.Thread(target=self.srv.serve_forever, args=(0.05,), daemon=True).start()

    def __enter__(self):
        return self

    def __exit__(self, *a):
        self.srv.shutdown()
        self.srv.server_close()


def normal(special=lambda r: False):
    def handle(r):
        if special(r):
            return
        p = r.q["path"]
        if p.endswith("/launches"):
            r.json(201, {"id": "L1", "number": 7})
        elif p.endswith("/attachments") or p.endswith("/complete"):
            r.json(201, {"id": "A1"})
        elif p.endswith("/results"):
            r.json(202, {"accepted": len([x for x in r.q["body"].split(b"\n") if x]), "duplicates": 0, "rejected": []})
        else:
            r.json(200, {})

    return handle


def stream(chunk, pause):
    def handle(r):
        r.send_response(200)
        r.end_headers()
        for _ in range(4000):
            r.wfile.write(chunk)
            r.wfile.flush()
            time.sleep(pause)

    return handle


def config(tmp_path, url, **env):
    base = {
        "FASTPROOF_URL": url, "FASTPROOF_TOKEN": TOKEN, "FASTPROOF_PROJECT": "demo",
        "FASTPROOF_SPOOL_DIR": str(tmp_path / "spool"), "FASTPROOF_FLUSH_TIMEOUT_MS": "1500",
    }
    return resolve_config({}, {**base, **env}, str(tmp_path))


def result(rid):
    return {"id": rid, "name": rid, "fullName": "suite." + rid, "status": "failed", "start": 1, "stop": 2, "retry": 0}


FILE = {"name": "shot", "contentType": "application/octet-stream", "body": b"attachment bytes"}


def plant(root, sid, meta=None, lines=None, mode=0o700):
    d = root / sid
    (d / "blobs").mkdir(parents=True, mode=0o700)
    full = {
        "v": 1, "reporter": "pytest-fastproof/0.1.0", "project": "demo", "launch": {"externalId": "ext-" + sid, "name": sid},
        "createdAt": "", "pid": 1, "host": "elsewhere", "ended": True,
    }
    (d / "meta.json").write_text(json.dumps({**full, **(meta or {})}))
    (d / "results.ndjson").write_text(lines if lines is not None else json.dumps({"v": 1, "result": result(sid), "blobs": []}) + "\n")
    for f in ("meta.json", "results.ndjson"):
        os.chmod(d / f, 0o600)
    os.chmod(d, mode)
    return d


@pytest.mark.parametrize("kind", ["silent", "drip", "endless", "wait", "garbage"])
def test_answers_cannot_hold_the_end_of_the_run(tmp_path, kind):
    handler = {
        "silent": lambda r: time.sleep(20),
        "drip": stream(b" ", 0.05),
        "endless": stream(b" " * (1 << 20), 0),
        "wait": lambda r: r.json(503, {}, Retry_After="60"),
        "garbage": lambda r: r.wfile.write(b"\x1b[31m::error::x\r\n\r\n"),
    }[kind]
    out = []
    with Hostile(handler) as s:
        cfg = config(tmp_path, s.url)
        cfg.request_timeout = 60
        c = Client(cfg, "test", out.append)
        started = time.time()
        c.start()
        c.finish(result("r1"), [FILE], False)
        stats = c.close("finished")
        assert time.time() - started < 5
    assert stats["spooled"] == 1 and stats["lost"] == 0
    lines = (tmp_path / "spool" / c.session_id / "results.ndjson").read_text().splitlines()
    assert len(lines) == 1, "the result is kept once"
    assert not any("::error" in ln or any(x in ln for x in CONTROL) for ln in out)


def test_results_without_an_answer_are_saved(tmp_path):
    def special(r):
        if not r.q["path"].endswith("/results"):
            return False
        time.sleep(20)
        return True

    with Hostile(normal(special)) as s:
        cfg = config(tmp_path, s.url)
        cfg.request_timeout = 60
        c = Client(cfg, "test", lambda m: None)
        c.start()
        c.finish(result("r1"), [], True)
        time.sleep(1)
        started = time.time()
        stats = c.close("finished")
        assert time.time() - started < 5
    assert (stats["sent"], stats["spooled"], stats["lost"]) == (0, 1, 0)


def test_one_answer_cannot_fill_the_memory():
    with Hostile(stream(b" " * (1 << 20), 0)) as s:
        r = Api(s.url, TOKEN, "demo", 30).request("POST", "/x", b"{}")
    assert r.status == 0 and "too large" in r.error


def test_answers_of_other_types_do_not_break_the_run(tmp_path):
    def special(r):
        if r.q["path"].endswith("/launches"):
            r.json(201, {"id": "L1", "number": "7\n::error::x"})
        elif r.q["path"].endswith("/results"):
            r.json(202, {"accepted": "many", "duplicates": None, "rejected": [None, 5, {"index": "x", "message": 7}]})
        else:
            return False
        return True

    out = []
    with Hostile(normal(special)) as s:
        c = Client(config(tmp_path, s.url), "test", out.append)
        c.start()
        c.finish(result("r1"), [], True)
        stats = c.close("finished")
    assert stats.get("launchNumber") is None
    assert not any("::error" in ln for ln in out)


def test_server_text_is_printed_without_commands(tmp_path):
    message = "bad\n::error file=a.js::x\r\n##vso[task.setvariable]y \x1b[31m##teamcity[x] section_start:1:a"
    out = []
    with Hostile(lambda r: r.json(400, {"message": message})) as s:
        c = Client(config(tmp_path, s.url), "test", out.append)
        c.start()
        c.finish(result("r1"), [], True)
        c.close("finished")
    assert out
    for ln in out:
        assert not any(x in ln for x in CONTROL)
        assert not any(x in ln for x in ("::error", "##vso", "##teamcity", "section_start:"))


def direct(target):
    def special(r):
        if not r.q["path"].endswith("/attachments/direct"):
            return False
        r.json(200, {"items": [{"sha256": "x", "status": "upload", "uploadId": "u1", **target}]})
        return True

    return normal(special)


def test_direct_upload_sends_the_signed_headers_without_the_token(tmp_path):
    with Hostile(lambda r: r.json(200, {})) as store:
        target = {
            "url": store.url + "/b/k?sig=1",
            "headers": {"Content-Type": "application/octet-stream", "x-amz-checksum-sha256": "YWJj"},
        }
        with Hostile(direct(target)) as s:
            c = Client(config(tmp_path, s.url, FASTPROOF_DIRECT_UPLOAD_MIN_BYTES="1"), "test", lambda m: None)
            c.start()
            c.finish(result("r1"), [FILE], False)
            assert c.close("finished")["sent"] == 1
        assert [q["body"] for q in store.seen] == [b"attachment bytes"]
        assert store.seen[0]["headers"]["Authorization"] is None
        assert store.seen[0]["headers"]["x-amz-checksum-sha256"] == "YWJj"


def test_other_targets_and_redirects_go_through_the_server(tmp_path):
    with Hostile(lambda r: r.json(200, {})) as other, Hostile(
        lambda r: r.json(307, {}, Location=other.url + "/after")
    ) as redirect:
        targets = [
            {"url": "file:///etc/hostname", "headers": {}},
            {"url": other.url + "/x", "headers": {"authorization": "Basic eDp5"}},
            {"url": other.url + "/x", "headers": {"x-other": "1"}},
            {"url": other.url + "/x", "headers": {"content-type": "a\r\nx-b: c"}},
            {"url": redirect.url + "/x", "headers": {}},
        ]
        for i, t in enumerate(targets):
            with Hostile(direct(t)) as s:
                c = Client(config(tmp_path / str(i), s.url, FASTPROOF_DIRECT_UPLOAD_MIN_BYTES="1"), "test", lambda m: None)
                c.start()
                c.finish(result("r1"), [FILE], False)
                assert c.close("finished")["sent"] == 1, t
                assert any(q["path"].endswith("/attachments") for q in s.seen)
        assert other.seen == []


def test_upload_target_rules():
    https, http = "https://fp.example.com", "http://fp.example.com"
    assert upload_target(https, "https://s3.example.com/k", {})
    assert upload_target(http, "http://s3.example.com/k", None)
    assert upload_target(http, "https://s3.example.com/k", {})
    for server, url in [
        (https, "http://s3.example.com/k"), (https, "https://u:p@s3.example.com/k"), (http, "ftp://s3.example.com/k"),
        (http, "file:///etc/passwd"), (https, "https:///k"), (https, None), (https, "https://s3.example.com/a b"),
    ]:
        assert upload_target(server, url, {}) is None, url


def test_the_client_opens_only_http_addresses(tmp_path):
    (tmp_path / "f").write_text("local")
    r = Api("file://" + str(tmp_path), TOKEN, "demo").request("GET", "/f")
    assert r.status == 0 and r.body is None


def test_spool_is_private_and_ignored_by_git(tmp_path):
    c = Client(config(tmp_path, "", FASTPROOF_OFFLINE="1"), "test", lambda m: None)
    c.finish(result("r1"), [FILE], False)
    assert c.close("finished")["spooled"] == 1
    spool = tmp_path / "spool"
    staged = files.write_staged(str(spool), str(spool / ".staging" / "run"), "a" * 64, b"x")
    everything = [spool, *spool.rglob("*")]
    assert len(everything) >= 9 and os.path.exists(staged)
    for p in everything:
        assert stat.S_IMODE(p.lstat().st_mode) & 0o077 == 0, p
    assert (spool / ".gitignore").read_text() == "*\n"


def test_spool_is_not_written_or_read_through_a_link(tmp_path):
    elsewhere = tmp_path / "elsewhere"
    elsewhere.mkdir()
    (tmp_path / "spool").symlink_to(elsewhere)
    out = []
    c = Client(config(tmp_path, "", FASTPROOF_OFFLINE="1"), "test", out.append)
    c.finish(result("r1"), [], False)
    assert c.close("finished")["lost"] >= 1
    assert "is a link" in "\n".join(out)
    assert list(elsewhere.iterdir()) == []
    plant(elsewhere, "a")
    assert list_sessions(str(tmp_path / "spool")) == []


def mac(sid, server, project="demo", token=TOKEN):
    return {"server": server, "mac": session_mac(token, server, project, sid, "ext-" + sid)}


def test_a_run_sends_only_sessions_of_this_user_server_token_and_project(tmp_path):
    with Hostile(normal()) as s:
        spool, server = tmp_path / "spool", server_id(s.url)
        spool.mkdir()
        plant(spool, "good", mac("good", server))
        plant(spool, "noserver")
        plant(spool, "otherserver", mac("otherserver", server_id("https://other.example.com")))
        plant(spool, "nomac", {"server": server})
        plant(spool, "othertoken", mac("othertoken", server, token="other"))
        plant(spool, "copied", mac("good", server))
        plant(spool, "otherproject", {**mac("otherproject", server, "shop"), "project": "shop"})
        plant(spool, "writable", mac("writable", server), mode=0o777)
        out = []
        c = Client(config(tmp_path, s.url), "test", out.append)
        c.start()
        c.close("finished")
        sent = [json.loads(q["body"])["externalId"] for q in s.seen if q["path"].endswith("/launches")]
        assert [e for e in sent if e.startswith("ext-")] == ["ext-good"]
        text = "\n".join(out)
        assert "2 saved sessions" in text and "another FASTPROOF_URL" in text
        assert "3 saved sessions" in text and "another token" in text
        assert "another project" in text and "other users can change them" in text
        r = flush_spool(Api(s.url, TOKEN, "demo"), str(spool), project="demo", token=TOKEN)
        assert (r["sessions"], r["foreign"], r["skipped"]) == (6, 4, {"otherproject": "project"})


def test_flush_reports_what_it_leaves_and_ends_with_1(tmp_path, monkeypatch, capsys):
    with Hostile(normal()) as s:
        spool = tmp_path / "spool"
        spool.mkdir()
        for k, v in {"URL": s.url, "TOKEN": TOKEN, "SPOOL_DIR": str(spool)}.items():
            monkeypatch.setenv("FASTPROOF_" + k, v)
        plant(spool, "a")
        assert main(["flush"]) == 0
        assert "1 of the sent sessions were recorded without this token" in capsys.readouterr().err
        (spool / "20270101T000000-1-aa").mkdir()  # another process is starting
        (spool / "note.txt").write_text("x")
        plant(spool, "a")
        (spool / "link").symlink_to(plant(tmp_path / "far", "far"))
        (plant(spool, "nometa") / "meta.json").unlink()
        assert main(["flush"]) == 1
        got = capsys.readouterr()
        assert "sent 1 results" in got.out and "2 saved sessions" in got.err and "(link, nometa)" in got.err
        assert main(["list"]) == 0 and "2 saved sessions" in capsys.readouterr().err
        linked = tmp_path / "linked"
        linked.symlink_to(spool)
        assert main(["flush", "--spool", str(linked)]) == 1
        assert "is a link" in capsys.readouterr().err
        assert main(["flush", "--spool", str(tmp_path / "missing")]) == 0


def test_the_message_for_another_user_says_what_to_do(tmp_path, monkeypatch):
    spool = tmp_path / "spool"
    plant(spool, "a")
    plant(spool, "b")
    monkeypatch.setattr(files, "_mine", lambda st: False)
    monkeypatch.setattr(files, "own_dir", lambda p: None)
    monkeypatch.setattr("pytest_fastproof.spool.own_dir", lambda p: None)
    found, skipped = scan_sessions(str(spool))
    uid = os.geteuid()
    assert found == [] and skipped == {"a": f"owner:{uid}", "b": f"owner:{uid}"}
    (line,) = skip_lines(str(spool), skipped)
    assert line.startswith("2 saved sessions") and f"as user {uid}" in line and "chown -R" in line


def test_an_existing_spool_directory_becomes_private(tmp_path):
    spool = tmp_path / "spool"
    spool.mkdir(mode=0o755)
    plant(spool, "20270101T000000-1-aa")
    assert files.tighten_root(str(spool)) is None
    assert stat.S_IMODE(spool.stat().st_mode) == 0o700 and (spool / ".gitignore").read_text() == "*\n"
    shared = tmp_path / "work"
    shared.mkdir(mode=0o755)
    (shared / "code.py").write_text("")
    out = []
    c = Client(config(tmp_path, "", FASTPROOF_OFFLINE="1", FASTPROOF_SPOOL_DIR=str(shared)), "test", out.append)
    c.start()
    c.close()
    assert stat.S_IMODE(shared.stat().st_mode) == 0o755 and not (shared / ".gitignore").exists()
    assert "also holds other files" in "\n".join(out)
    assert files.tighten_root(str(tmp_path / "missing")) is None


def test_attachments_get_time_for_their_size():
    assert api.attachment_timeout(0) == 120 and api.attachment_timeout(512 * 1024 * 1024) == 120 + 1024
    a, seen = Api("http://127.0.0.1:9", TOKEN, "demo", 1), []
    a.request = lambda *p, **k: seen.append(k["timeout"]) or api._Response(201, {"id": "A"})
    a.upload_attachment("L", "n", "a/b", body=b"x" * 1024 * 1024)
    assert seen == [122.0]


def test_an_odd_content_type_does_not_keep_a_result_back(tmp_path):
    a, seen = Api("http://127.0.0.1:9", TOKEN, "demo", 1), []
    a.request = lambda *p, **k: seen.append(p[3]) or api._Response(201, {"id": "A"})
    for given in ("a\r\nb: c", "картинка", "image/png"):
        a.upload_attachment("L", "n", given, body=b"x")
    assert seen == ["application/octet-stream", "application/octet-stream", "image/png"]


def test_a_blob_name_of_another_type_does_not_stop_the_session(tmp_path):
    line = json.dumps({"v": 1, "result": result("r"), "blobs": [{"sha256": {"a": 1}, "name": "x", "contentType": "a/b"}]}) + "\n"
    plant(tmp_path / "spool", "a", lines=line)
    with Hostile(normal()) as s:
        assert flush_spool(Api(s.url, TOKEN, "demo"), str(tmp_path / "spool"))["sessions"] == 1


def test_special_files_links_and_broken_sessions(tmp_path):
    root = tmp_path / "spool"
    root.mkdir()
    secret = tmp_path / "secret"
    secret.write_text(json.dumps({"v": 1, "result": result("leak"), "blobs": []}) + "\n")

    def replace(d, name, make):
        (d / name).unlink(missing_ok=True) if name != "blobs" else (d / name).rmdir()
        make(d / name)

    replace(plant(root, "fifo-meta"), "meta.json", os.mkfifo)
    replace(plant(root, "fifo-results"), "results.ndjson", os.mkfifo)
    replace(plant(root, "link-results"), "results.ndjson", lambda p: p.symlink_to(secret))
    replace(plant(root, "fifo-progress"), "progress.json", os.mkfifo)
    (root / "link-session").symlink_to(plant(tmp_path / "far", "far"))
    for sid, text in [("null", "null"), ("list", "[]"), ("deep", "[" * 200_000), ("nolaunch", '{"v":1,"project":"demo"}')]:
        (plant(root, "bad-" + sid) / "meta.json").write_text(text)
    (plant(root, "negative") / "progress.json").write_text('{"lines": -5}')
    plant(root, "odd-lines", lines='5\nnull\n{"blobs": 3}\n{"result": {"attachments": 4}}\n' + "[" * 200_000 + "\n")
    sha = hashlib.sha256(b"x").hexdigest()
    entry = {
        "v": 1, "result": {**result("lb"), "attachments": [{"id": "blob:" + sha}]},
        "blobs": [{"sha256": sha, "name": "x", "contentType": "a/b", "size": 1}],
    }
    away = tmp_path / "blobs-away"
    away.mkdir()
    (away / sha).write_bytes(b"x")
    replace(plant(root, "link-blobs", lines=json.dumps(entry) + "\n"), "blobs", lambda p: p.symlink_to(away))
    with Hostile(normal()) as s:
        started = time.time()
        r = flush_spool(Api(s.url, TOKEN, "demo", 2, 0), str(root))
        assert time.time() - started < 10
        bodies = b"\n".join(q["body"] for q in s.seen)
        assert not any(q["path"].endswith("/attachments") for q in s.seen)
    assert b"leak" not in bodies and b"ext-far" not in bodies
    for rid in (b"negative", b"fifo-progress", b"lb"):
        assert b'"id": "' + rid + b'"' in bodies or b'"id":"' + rid + b'"' in bodies, rid
    assert (root / "fifo-results").exists() and (root / "link-results").exists()
    assert r["errors"]


def test_attachments_that_are_not_files_are_left_out(tmp_path):
    os.mkfifo(tmp_path / "pipe")
    with Hostile(normal()) as s:
        c = Client(config(tmp_path, s.url), "test", lambda m: None)
        c.start()
        c.finish(result("r1"), [{"name": "p", "contentType": "text/plain", "path": str(tmp_path / "pipe")}], False)
        started = time.time()
        assert c.close("finished")["sent"] == 1
        assert time.time() - started < 3


def test_printable():
    assert printable("a\r\n::error::b") == "a : :error::b"
    assert printable("::set-output name=x::1") == ": :set-output name=x::1"
    assert printable("tests/a.py::TestX::test_y [1]") == "tests/a.py::TestX::test_y [1]"
    assert printable("##[error]x ##vso[y] ##teamcity[z]") == "# #[error]x # #vso[y] # #teamcity[z]"
    assert printable("a\u202eb\u009bc\u2028d") == "a b c d"
    assert len(printable("x" * 5000)) == 2001


def test_addresses():
    assert clean_url("https://ci:s3cret@git.example.com/a/b.git?token=x#y") == "https://git.example.com/a/b.git"
    assert clean_url("https://a@b:c@git.example.com/a") == "https://git.example.com/a"
    assert clean_url("git@git.example.com:a/b.git") == "git@git.example.com:a/b.git"
    assert clean_url("ci:s3cret@git.example.com:a/b.git") == "git.example.com:a/b.git"
    env = {
        "JENKINS_URL": "x", "JOB_NAME": "j", "BUILD_NUMBER": "1",
        "BUILD_URL": "https://u:p@ci.example.com/job/1/", "GIT_URL": "https://u:p@git.example.com/a/b",
    }
    ci = detect_ci(env)
    assert ci["ci"]["url"] == "https://ci.example.com/job/1/"
    assert ci["vcs"]["repository"] == "https://git.example.com/a/b"
    assert plain_http_warning("http://fp.example.com", TOKEN)
    for u in ("https://fp.example.com", "http://localhost:8080", "http://127.0.0.1:1", "http://[::1]:1"):
        assert plain_http_warning(u, TOKEN) is None
    assert plain_http_warning("http://fp.example.com", "") is None


def test_session_mac_is_the_same_in_every_reporter():
    server = server_id("https://fastproof.example.com/base")
    want = "fc47033ff89fa57cae50125acad23f53cb0d20bd9cb96612d7d4e13baea14cd2"
    assert session_mac("fp_example-token", server, "shop", "20270101T010114-5530-7b0ce8fd", "ci-é-1") == want
    assert session_mac("", server, "shop", "s", "e") == ""


def test_server_id_is_the_same_in_every_reporter():
    want = "5e741467c65872ff6c2ed31aabfc78553b5b94e955a1cb2078fb7e34147a7978"
    assert server_id("HTTPS://user:pw@FastProof.Example.com:443/base/") == want


def test_a_slow_tls_handshake_ends_at_the_time_limit():
    with socket.socket() as srv:
        srv.bind(("127.0.0.1", 0))
        srv.listen()

        def drip():
            conn, _ = srv.accept()
            with conn:
                try:
                    conn.sendall(b"\x16\x03\x03\x40\x00\x02\x00\x3f\xfc")
                    for _ in range(200):
                        conn.sendall(b"\x00")
                        time.sleep(0.05)
                except OSError:
                    pass

        threading.Thread(target=drip, daemon=True).start()
        started = time.time()
        r = Api(f"https://127.0.0.1:{srv.getsockname()[1]}", TOKEN, "demo", 1).request("GET", "/x")
        assert r.status == 0 and time.time() - started < 3


def test_every_address_of_a_host_shares_one_time_limit(monkeypatch):
    tried = []

    class Dead(socket.socket):
        def connect(self, address):
            tried.append(address)
            time.sleep(min(self.gettimeout(), 0.3))
            raise TimeoutError("timed out")

    monkeypatch.setattr(api.socket, "getaddrinfo", lambda *a, **k: [(socket.AF_INET, socket.SOCK_STREAM, 0, "", ("192.0.2.1", 1))] * 50)
    monkeypatch.setattr(api.socket, "socket", Dead)
    started = time.time()
    assert Api("http://many.example.com", TOKEN, "demo", 1).request("GET", "/x").status == 0
    assert time.time() - started < 2 and 2 <= len(tried) < 8
