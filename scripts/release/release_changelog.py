#!/usr/bin/env python3
"""Read the release changes from the admitted source commit."""

import os
import re
import subprocess
import sys


SECTION = re.compile(r"\[(Unreleased|[0-9]+\.[0-9]+\.[0-9]+)\](?: +- +[0-9]{4}-[0-9]{2}-[0-9]{2})?")
SUBHEADINGS = {"### Added", "### Changed", "### Fixed", "### Removed", "### Deprecated", "### Security"}
HTML = re.compile(r"</?[A-Za-z][A-Za-z0-9-]*(?=[ />]|$)|<![A-Za-z\[]|<\?")
COMMENT_OR_LITERAL = re.compile(r"<!--|\\[\\<>`]|(?<!`)(`+)(?!`).*?(?<!`)\1(?!`)")


def visible_text(line, inside):
    parts = []
    while True:
        if inside:
            _, end, line = line.partition("-->")
            if not end:
                return "".join(parts), True
        token = COMMENT_OR_LITERAL.search(line)
        if not token:
            return "".join(parts) + line, False
        parts.append(line[:token.start()])
        inside = token[0] == "<!--"
        parts.append(" " if inside else "literal")
        line = line[token.end():]
        # CommonMark closes `<!-->` and `<!--->` at once.
        for closer in (">", "->"):
            if inside and line.startswith(closer):
                inside = False
                line = line[len(closer):]


def sections(changelog):
    # Classify the source without rewriting the Markdown copied into the notes.
    lines = changelog.split("\n")
    version = None
    fence = ""
    comment = False
    block_column = 0
    list_columns = []
    for index, raw_line in enumerate(lines):
        line = raw_line.expandtabs(4)
        indent = len(line) - len(line.lstrip(" "))
        if line.strip():
            while list_columns and indent < list_columns[-1]:
                list_columns.pop()
            if indent < block_column:
                fence, comment = "", False
        if fence:
            marker = re.fullmatch(r" {0,3}(`{3,}|~{3,}) *", line[block_column:])
            if marker and marker[1].startswith(fence):
                fence = ""
            elif line.strip():
                has_changes = True
            continue
        column = list_columns[-1] if list_columns else 0
        if not comment:
            while item := re.match(r" {0,3}(?:[-+*]|[0-9]{1,9}[.)])(?:( {1,4})(?=\S)| *$)", line[column:]):
                # A marker without text uses one column of padding.
                column += item.end() if item[1] else len(item[0].rstrip()) + 1
                list_columns.append(column)
        content = line[column:]
        if not comment and (marker := re.fullmatch(r" {0,3}(`{3,}|~{3,})(.*)", content)) and (
            marker[1][0] == "~" or "`" not in marker[2]
        ):
            fence, block_column = marker[1], column
            continue
        visible, comment = visible_text(content, comment)
        if comment:
            block_column = column
        heading = re.fullmatch(r" {0,3}(#{1,6})(?: +(.*))?", visible)
        if heading:
            label = re.sub(r"(?:^| +)#+ *$", "", heading[2] or "").rstrip()
            if not comment and column == 0 and heading[1] == "##" and (section := SECTION.fullmatch(label)):
                if version is not None:
                    yield version, "\n".join(lines[body_start:index]), has_changes, problem
                version, body_start, has_changes, problem = section[1], index + 1, False, None
                continue
        if version is None or not visible.strip():
            continue
        nested = visible
        while prefix := re.match(r" {0,3}(?:> *|(?:[-+*]|[0-9]{1,9}[.)]) +)", nested):
            nested = nested[prefix.end():]
        if HTML.search(visible):
            problem = "contains raw HTML. Use Markdown or an HTML comment instead."
        elif re.match(r"^ {0,3}#{1,6}(?: |$)", nested) or re.fullmatch(r" {0,3}(?:=+|-+) *", nested):
            if not (column == 0 and visible.strip() in SUBHEADINGS):
                problem = problem or "has an unsupported heading. Use Added, Changed, Fixed, Removed, Deprecated or Security."
        else:
            has_changes = True
    if version is not None:
        if fence or comment:
            problem = problem or "has an unclosed code fence or comment."
        yield version, "\n".join(lines[body_start:]), has_changes, problem


def release_changes(version, commit, env):
    try:
        changelog = subprocess.check_output(
            ["git", "cat-file", "blob", f"{commit}:CHANGELOG.md"], encoding="utf-8", stderr=subprocess.PIPE,
            env=env | {"GIT_NO_REPLACE_OBJECTS": "1", "GIT_NO_LAZY_FETCH": "1", "GIT_ALLOW_PROTOCOL": ""}, timeout=15,
        )
    except (OSError, subprocess.SubprocessError, UnicodeError):
        raise ValueError("Could not read CHANGELOG.md at the approved source commit.") from None
    entries = [(body, has_changes, problem) for name, body, has_changes, problem in sections(changelog) if name == version]
    if len(entries) != 1:
        raise ValueError(f"CHANGELOG.md must contain exactly one section for {version}.")
    body, has_changes, problem = entries[0]
    if problem:
        raise ValueError(f"The CHANGELOG.md section for {version} {problem}")
    if not has_changes:
        raise ValueError(f"The CHANGELOG.md section for {version} is empty.")
    return body.strip("\n")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit("Usage: release_changelog.py VERSION COMMIT")
    try:
        release_changes(*sys.argv[1:], os.environ.copy())
    except ValueError as error:
        sys.exit(str(error))
