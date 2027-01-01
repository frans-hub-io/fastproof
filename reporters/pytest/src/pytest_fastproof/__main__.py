"""``python -m pytest_fastproof flush|list``: send or show what earlier runs left in the spool."""

from __future__ import annotations

import argparse
import sys
import time
from typing import List, Optional

from .api import Api
from .config import resolve_config
from .safe import plain_http_warning, printable
from .spool import flush_spool, scan_sessions, skip_lines


def main(argv: Optional[List[str]] = None) -> int:
    p = argparse.ArgumentParser(prog="pytest-fastproof", description="FastProof spool tools")
    sub = p.add_subparsers(dest="cmd", required=True)
    f = sub.add_parser(
        "flush",
        help="send spooled results (FASTPROOF_URL, FASTPROOF_TOKEN; FASTPROOF_PROJECT limits it to one project,"
        " otherwise each session goes to the project it was recorded for)",
    )
    f.add_argument("--spool", help="spool directory (default .fastproof/spool or FASTPROOF_SPOOL_DIR)")
    f.add_argument("--timeout", type=float, default=600.0)
    ls = sub.add_parser("list", help="list spooled sessions")
    ls.add_argument("--spool")
    a = p.parse_args(argv)
    cfg = resolve_config({"spool_dir": a.spool})
    if a.cmd == "list":
        sessions, skipped = scan_sessions(cfg.spool_dir)
        for s in sessions:
            m = s["meta"]
            state = "ended" if m.get("ended") else "interrupted"
            fields = (s["id"], m["project"], m["launch"]["externalId"])
            print("\t".join([printable(f, 300) for f in fields] + [state]))
        for line in skip_lines(cfg.spool_dir, skipped):
            print(printable(line), file=sys.stderr)
        return 0
    if not cfg.url:
        print("FASTPROOF_URL is required", file=sys.stderr)
        return 2
    warning = plain_http_warning(cfg.url, cfg.token)
    if warning:
        print(warning, file=sys.stderr)
    sessions, skipped = scan_sessions(cfg.spool_dir)
    projects = [cfg.project] if cfg.project else sorted({s["meta"]["project"] for s in sessions})
    deadline = time.time() + a.timeout
    r = {"sessions": 0, "results": 0, "failed": 0, "remaining": 0, "foreign": 0, "errors": []}
    for project in projects:
        api = Api(cfg.url, cfg.token, project, cfg.request_timeout)
        api.deadline = deadline
        one = flush_spool(api, cfg.spool_dir, deadline=deadline, project=project, token=cfg.token)
        for k in ("sessions", "results", "failed", "remaining", "foreign"):
            r[k] += one[k]
        r["errors"].extend(one["errors"])
        skipped.update({k: v for k, v in one["skipped"].items() if cfg.project or v != "project"})
    print(f"sent {r['results']} results from {r['sessions']} sessions; {r['remaining']} left, {r['failed']} rejected")
    for e in r["errors"][:5]:
        print(f"  {printable(e, 500)}", file=sys.stderr)
    if r["foreign"]:
        print(f"{r['foreign']} of the sent sessions were recorded without this token", file=sys.stderr)
    for line in skip_lines(cfg.spool_dir, skipped):
        print(printable(line), file=sys.stderr)
    return 1 if r["remaining"] or skipped else 0


if __name__ == "__main__":
    sys.exit(main())
