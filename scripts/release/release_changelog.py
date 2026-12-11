#!/usr/bin/env python3
"""Read the release changes from the admitted source commit."""

import os
import re
import subprocess
import sys


HTML = re.compile(r"</?[A-Za-z][A-Za-z0-9-]*(?=[ \t/>]|$)|<![A-Za-z\[]|<\?", re.MULTILINE)
# Code spans and escapes may show a tag as text.
LITERAL = re.compile(r"\\[\\<>`]|(?<!`)(`+)(?!`).*?(?<!`)\1(?!`)")
DATE = r"(?: - [0-9]{4}-[0-9]{2}-[0-9]{2})?"
# CommonMark allows a fence marker at most three spaces in; four make indented code.
FENCE = re.compile(r" {0,3}(`{3,}|~{3,})")
RELEASE = re.compile(rf"## \[(?:Unreleased|[0-9]+\.[0-9]+\.[0-9]+)\]{DATE}")


def heading(version):
    return re.compile(rf"## \[{re.escape(version)}\]{DATE}")


def hidden(lines):
    # A heading inside a code fence or HTML comment is example text, not a release boundary.
    fence, comment, inside = "", False, []
    for line in lines:
        inside.append(bool(fence) or comment)
        if fence:
            if re.fullmatch(rf" {{0,3}}{fence[0]}{{{len(fence)},}}\s*", line):
                fence = ""
            continue
        if not comment and (marker := FENCE.match(line)):
            fence = marker[1]
            continue
        rest = LITERAL.sub("", line)
        while (index := rest.find("-->" if comment else "<!--")) >= 0:
            rest, comment = rest[index + (3 if comment else 4):], not comment
    return inside + [bool(fence) or comment]


def section(changelog, version):
    lines = changelog.split("\n")
    inside = hidden(lines)
    pattern = heading(version)
    starts = [index for index, line in enumerate(lines) if not inside[index] and pattern.fullmatch(line.rstrip())]
    if len(starts) != 1:
        raise ValueError(f"CHANGELOG.md must contain exactly one section for {version}.")
    end = next((index for index in range(starts[0] + 1, len(lines))
                if not inside[index] and RELEASE.fullmatch(lines[index].rstrip())), len(lines))
    if inside[end]:
        raise ValueError(f"The CHANGELOG.md section for {version} ends inside an unclosed code fence or HTML comment.")
    body = "\n".join(lines[starts[0] + 1:end]).strip("\n")
    if not body.strip():
        raise ValueError(f"The CHANGELOG.md section for {version} is empty.")
    if HTML.search(LITERAL.sub("literal", body)):
        raise ValueError(f"The CHANGELOG.md section for {version} contains raw HTML, which includes tags in code blocks "
                         "and comments. Show a tag as text in a code span or with a backslash escape.")
    return body


def release_changes(version, commit, env):
    try:
        changelog = subprocess.check_output(
            ["git", "cat-file", "blob", f"{commit}:CHANGELOG.md"], encoding="utf-8", stderr=subprocess.PIPE,
            env=env | {"GIT_NO_REPLACE_OBJECTS": "1", "GIT_NO_LAZY_FETCH": "1", "GIT_ALLOW_PROTOCOL": ""}, timeout=15,
        )
    except (OSError, subprocess.SubprocessError, UnicodeError):
        raise ValueError("Could not read CHANGELOG.md at the approved source commit.") from None
    return section(changelog, version)


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit("Usage: release_changelog.py VERSION COMMIT")
    try:
        release_changes(*sys.argv[1:], os.environ.copy())
    except ValueError as error:
        sys.exit(str(error))
