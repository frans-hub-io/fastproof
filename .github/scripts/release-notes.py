#!/usr/bin/env python3
"""Print the section of one version from docs/release-notes.md for a GitHub release.

Links to other pages of the documentation become absolute links to the documentation site.
"""

import re
import sys
from pathlib import Path

SITE = "https://fastproof.franshub.io/"
LINK = re.compile(r"\]\((?!https?://|mailto:|#)([^)\s]+?)\.md(#[^)\s]*)?\)")


def section(text, version):
    lines = text.splitlines()
    try:
        start = lines.index(f"## {version}") + 1
    except ValueError:
        return None
    body = []
    for line in lines[start:]:
        if line.startswith("## "):
            break
        body.append(line)
    return "\n".join(body).strip("\n")


def absolute(match):
    page, anchor = match.group(1), match.group(2) or ""
    page = page.removeprefix("./")
    if page == "index":
        url = SITE
    elif page.endswith("/index"):
        url = SITE + page.removesuffix("index")
    else:
        url = SITE + page + "/"
    return f"]({url}{anchor})"


def main(argv):
    if len(argv) not in (2, 3):
        print("usage: release-notes.py VERSION [docs/release-notes.md]", file=sys.stderr)
        return 2
    version = argv[1].removeprefix("v")
    path = Path(argv[2]) if len(argv) == 3 else Path(__file__).resolve().parents[2] / "docs" / "release-notes.md"
    body = section(path.read_text(encoding="utf-8"), version)
    if not body:
        print(f"{path} has no non-empty section ## {version}", file=sys.stderr)
        return 1
    print(LINK.sub(absolute, body))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
