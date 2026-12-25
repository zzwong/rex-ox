#!/usr/bin/env python3
"""Bind independent native checks to the same build before issuing a receipt."""

import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import sys
import time
from zipfile import BadZipFile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from release_inputs import api_get

spec = importlib.util.spec_from_file_location("package_receipt", HERE / "package-receipt.py")
receipt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(receipt)

SUITES = ("tar", "rpm", "ubuntu", "debian")
GRID = "lab_grid"


def artifact_name(source):
    return f'check-{source["arch"]}-{source["commit"]}-attempt-{source["build_attempt"]}'


def wait_for_build(env, source, output):
    # The test runners prepare their images before the builder has uploaded its files.
    run = source["build_run"]
    attempt = source["build_attempt"]
    name = artifact_name(source)
    start = time.monotonic()
    while time.monotonic() - start < 150 * 60:
        jobs = api_get(env, f"actions/runs/{run}/attempts/{attempt}/jobs?per_page=100")
        builders = [job for job in jobs["jobs"] if job["name"] == f'build-{source["arch"]}']
        if len(builders) != 1 or jobs["total_count"] != len(jobs["jobs"]):
            raise ValueError("Expected one native builder on this attempt.")
        builder = builders[0]
        if (builder["run_id"] != int(run) or builder["run_attempt"] != int(attempt)
                or builder["head_sha"] != source["commit"]):
            raise ValueError("Wrong native builder, source or attempt.")
        if builder["status"] != "completed":
            # Eight readers share the repository's API budget. Back off on long builds.
            time.sleep(15 if time.monotonic() - start < 1200 else 90)
            continue
        if builder["conclusion"] != "success":
            raise ValueError("The native builder did not pass.")
        page = api_get(env, f"actions/runs/{run}/artifacts?name={name}")
        if page.get("total_count") != 1 or len(page["artifacts"]) != 1:
            raise ValueError("Expected exactly one build artifact for this attempt.")
        artifact = page["artifacts"][0]
        origin = artifact["workflow_run"]
        if (artifact["name"] != name or artifact["expired"] is not False or origin["id"] != int(run)
                or origin["head_sha"] != source["commit"] or type(artifact["id"]) is not int):
            raise ValueError("The build artifact does not belong to this source and run.")
        identifier = receipt.checked(receipt.POSITIVE, str(artifact["id"]), "artifact ID")
        digest = receipt.checked("sha256:" + receipt.DIGEST, artifact["digest"], "artifact digest")
        print(f"id={identifier}\ndigest={digest[7:]}", file=output)
        return
    raise ValueError("Timed out waiting for the native build.")


def inputs(directory, source, *, archive=None):
    pairs, limits = receipt.handoff_limits(source, reading=False)
    del limits[receipt.DEB_QUALIFICATION]
    limits[GRID] = receipt.PACKAGE_LIMIT
    if archive:
        directory.rmdir()
        receipt.restore_archive(directory.parent / "download", directory, limits, archive)
    with receipt.open_handoff(directory, limits) as files:
        digests = receipt.checked_packages(files, pairs, limits)
        digests[GRID] = receipt.stream_sha256(files[GRID], limits[GRID])
    return digests


def fingerprint(source, digests):
    return hashlib.sha256(receipt.encode(source | {"files": digests})).hexdigest()


def check_result(env, suite, fingerprint, evidence):
    binding = {"suite": suite, "status": "pass", "inputs": fingerprint,
               "id": receipt.checked(receipt.POSITIVE, env["INPUT_ID"], "artifact ID"),
               "digest": receipt.checked(receipt.DIGEST, env["INPUT_DIGEST"], "artifact digest")}
    return json.dumps(binding | {"evidence": evidence}, sort_keys=True, separators=(",", ":"))


def merge_results(env, fingerprint, grid_digest):
    records = {}
    for suite in SUITES:
        raw = env[f"{suite.upper()}_RESULT"]
        evidence = json.loads(raw, object_pairs_hook=receipt.unique_object)["evidence"]
        if raw != check_result(env, suite, fingerprint, evidence):
            raise ValueError(f"Wrong {suite} check, status, files or attempt.")
        if suite in receipt.DEB_GUESTS:
            if (not isinstance(evidence, dict) or len(evidence["rows"]) != 2
                    or any(row["suite"] != suite for row in evidence["rows"])
                    or evidence["fixture"]["lab_grid_sha256"] != grid_digest):
                raise ValueError(f"Unexpected {suite} rows or lab helper.")
            records[suite] = evidence
        elif evidence is not None:
            raise ValueError(f"Unexpected {suite} evidence.")
    ubuntu, debian = records["ubuntu"], records["debian"]
    expected = ubuntu | {"rows": debian["rows"], "regression": None}
    if json.dumps(debian, sort_keys=True) != json.dumps(expected, sort_keys=True):
        raise ValueError("The Ubuntu and Debian checks disagree on their inputs.")
    ubuntu["rows"].extend(debian["rows"])
    return (json.dumps(ubuntu, indent=2) + "\n").encode("ascii")


def run(command, root, env, output):
    source = receipt.build_identity(env)
    if command == "wait":
        return wait_for_build(env, source, output)
    directory = root / "handoff"
    archive = None
    if command in ("restore", "combine"):
        archive = receipt.checked(receipt.DIGEST, env["INPUT_DIGEST"], "artifact digest")
    digests = inputs(directory, source, archive=archive)
    stamp = fingerprint(source, digests)
    if command == "stage":
        print(f"name={artifact_name(source)}", file=output)
        receipt.upload_list(directory, digests, output)
    if command in ("stage", "restore"):
        print(f"inputs={stamp}", file=output)
        return
    if stamp != env["EXPECTED_INPUTS"]:
        raise ValueError("Package inputs or build attempt changed.")
    if command == "result":
        suite = env["SUITE"]
        if suite not in SUITES:
            raise ValueError("Unknown package check.")
        evidence = None
        if suite in receipt.DEB_GUESTS:
            with (root / "work/debian-evidence" / f"{suite}.json").open("rb") as stream:
                data = receipt.read_bounded(stream, receipt.DEB_QUALIFICATION_LIMIT, suite)
            evidence = json.loads(data, object_pairs_hook=receipt.unique_object)
        print(f"result={check_result(env, suite, stamp, evidence)}", file=output)
        return
    record = merge_results(env, stamp, digests[GRID])
    receipt.verify_deb_qualification(record, source, digests)
    (directory / GRID).unlink()
    with (directory / receipt.DEB_QUALIFICATION).open("xb") as stream:
        stream.write(record)
    checked, _ = receipt.package_digests(directory, source, receipt_sha=None)
    print(f"qualified-sha={receipt.qualification_digest(env, checked)}", file=output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("stage", "wait", "restore", "result", "combine"))
    args = parser.parse_args()
    try:
        root = Path(os.environ["RUNNER_TEMP"]) / "rex-ox-candidate"
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
            run(args.command, root, os.environ, output)
    except (BadZipFile, KeyError, OSError, TypeError, ValueError, RecursionError) as error:
        sys.exit(f"Package checks: {error}")
