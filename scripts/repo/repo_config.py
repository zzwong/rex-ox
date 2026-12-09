"""Read and check scripts/repo/config.json, shared by build-repo.py and sign-repo.py."""

from datetime import datetime, timezone
import json
from pathlib import Path
import re

CONFIG = Path(__file__).resolve().parent / "config.json"
TAG = re.compile(r"v(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})")
TIMESTAMP = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z")
FINGERPRINT = re.compile(r"[0-9A-F]{40}")


def _unique_object(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("The JSON document repeats a key.")
    return result


def read_json(path: str | Path) -> object:
    try:
        return json.loads(Path(path).read_text(encoding="utf-8"), object_pairs_hook=_unique_object)
    except (UnicodeError, json.JSONDecodeError) as error:
        raise ValueError(f"{path} is not valid JSON: {error}") from None


def version_key(tag: str) -> tuple[int, ...]:
    match = TAG.fullmatch(tag) if isinstance(tag, str) else None
    if match is None:
        raise ValueError(f"{tag!r} is not a release tag of the form vX.Y.Z.")
    return tuple(int(part) for part in match.groups())


def timestamp_epoch(value):
    if not isinstance(value, str) or not TIMESTAMP.fullmatch(value):
        raise ValueError(f"{value!r} is not a UTC time like 2026-01-02T03:04:05Z.")
    return int(datetime.strptime(value, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc).timestamp())


def load_config(path=CONFIG):
    """Return the checked config.

    Entries in withdrawn are never removed. Their times keep the repository
    Date from moving back, and apt silently keeps its old index when it does.
    """
    config = read_json(path)
    if not isinstance(config, dict) or config.keys() != {"schema", "floor", "keep", "withdrawn",
                                                          "archive_key_fingerprint"}:
        raise ValueError(f"{path} must have exactly schema, floor, keep, withdrawn and archive_key_fingerprint.")
    if type(config["schema"]) is not int or config["schema"] != 1:
        raise ValueError(f"{path} has an unknown schema.")
    version_key(config["floor"])
    if type(config["keep"]) is not int or not 1 <= config["keep"] <= 10:
        raise ValueError(f"{path}: keep must be a whole number from 1 to 10.")
    withdrawn = config["withdrawn"]
    if not isinstance(withdrawn, list) or not all(
            isinstance(entry, dict) and entry.keys() == {"tag", "withdrawn_at"} for entry in withdrawn):
        raise ValueError(f"{path}: withdrawn must list objects with exactly a tag and withdrawn_at.")
    for entry in withdrawn:
        version_key(entry["tag"])
        timestamp_epoch(entry["withdrawn_at"])
    if len({entry["tag"] for entry in withdrawn}) != len(withdrawn):
        raise ValueError(f"{path}: withdrawn names a tag twice.")
    fingerprint = config["archive_key_fingerprint"]
    if fingerprint is not None and not (isinstance(fingerprint, str) and FINGERPRINT.fullmatch(fingerprint)):
        raise ValueError(f"{path}: archive_key_fingerprint must be null or 40 uppercase hexadecimal digits.")
    return config


def withdrawn_times(config):
    return {entry["tag"]: entry["withdrawn_at"] for entry in config["withdrawn"]}
