#!/usr/bin/env python3
"""Render the slowest build units from a stable Cargo --timings HTML report."""

import json
import re
import sys
from pathlib import Path


def main(report: Path) -> None:
    print("\n### Cargo release build timings\n")
    # Stable Cargo exposes unit data only in the HTML report. GitHub's job
    # summary cannot render its interactive chart or run its JavaScript.
    html = report.read_text()
    data = re.search(r"^const UNIT_DATA = ", html, re.M)
    if data is None:
        raise ValueError("Cargo timing report has no unit data")
    units, _ = json.JSONDecoder().raw_decode(html, data.end())
    units.sort(key=lambda unit: unit["duration"], reverse=True)
    print(f"Slowest {min(20, len(units))} of {len(units)} build units (which can overlap).\n")
    print("| Build unit | Start (s) | Duration (s) |\n|---|---:|---:|")
    for unit in units[:20]:
        label = f'{unit["name"]} v{unit["version"]}{unit["target"]}'
        print(f'| `{label}` | {unit["start"]:.2f} | {unit["duration"]:.2f} |')


if __name__ == "__main__":
    try:
        main(Path(sys.argv[1]))
    except (OSError, ValueError, KeyError) as error:
        # Instrumentation should not block a release if Cargo changes its HTML.
        print(f"Unable to summarize the Cargo timings: {error}")
        print(f"::warning::Unable to summarize the Cargo timings: {error}", file=sys.stderr)
