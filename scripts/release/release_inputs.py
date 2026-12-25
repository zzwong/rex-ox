"""Check GitHub release handoff identities and the source admission."""

import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

REPO = "zzwong/rex-ox"
ENDPOINT = f"repos/{REPO}"
WORKFLOW = ".github/workflows/release-linux.yml"
SCRIPTS = Path(__file__).resolve().parent
SHA = r"[0-9a-f]{40}"
DIGEST = r"[0-9a-f]{64}"
POSITIVE = r"[1-9][0-9]{0,19}"
PACKAGES = {"X86": "linux-x86_64", "ARM": "linux-aarch64"}
METADATA = {"MANIFEST": "linux-manifests", "PROOF": "linux-manifest-proofs"}
PACKAGE_JOBS = tuple(f"{job}-{arch}" for arch in ("x86_64", "aarch64")
                     for job in ("build", "tar", "rpm", "ubuntu", "debian", "package"))
CANDIDATE_JOB = "Verify packages and prepare unsigned manifests"
SIGN_JOB = "Approve and sign the four manifests"
PROOF_JOB = "Verify signed release inventory"


def fields(env, keys, pattern):
    for key in keys:
        if not re.fullmatch(pattern, env[key]):
            raise ValueError(f"Invalid {key} from the admitted release jobs.")


def unique_object(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("GitHub returned ambiguous JSON.")
    return result


def api_get(env, resource, *, paginate=False):
    if not env.get("GH_TOKEN"):
        raise ValueError("Use the workflow token for authenticated GitHub checks.")
    command = ["gh", "api", "--hostname", "github.com", "--method", "GET"]
    if paginate:
        command += ["--paginate", "--slurp"]
    try:
        result = subprocess.run(command + [f"{ENDPOINT}/{resource}"], env=env, capture_output=True, timeout=120)
        if not result.returncode:
            return json.loads(result.stdout, object_pairs_hook=unique_object)
    except (OSError, subprocess.SubprocessError, ValueError, RecursionError):
        pass
    raise ValueError("GitHub did not return a complete response to a release check.")


def artifact_bindings(env, *, signed):
    prefixes = PACKAGES | (METADATA if signed else {})
    attempt = env["GITHUB_RUN_ATTEMPT"]
    fields(env, ("SOURCE_SHA",), SHA)
    fields(env, ("GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT"), POSITIVE)
    if any(env[key] != attempt for key in ("SOURCE_ATTEMPT", "X86_ATTEMPT", "ARM_ATTEMPT")):
        raise ValueError("Source admission and both package jobs must run on this attempt. Rerun all jobs or dispatch again.")
    if len({env[f"{prefix}_ID"] for prefix in prefixes}) != len(prefixes):
        raise ValueError("Expected distinct release artifact IDs.")
    fields(env, (f"{prefix}_ID" for prefix in prefixes), POSITIVE)
    fields(env, (f"{prefix}_DIGEST" for prefix in prefixes), DIGEST)
    fields(env, ("X86_RECEIPT", "ARM_RECEIPT"), DIGEST)
    if signed:
        fields(env, (f"{arch}_{kind}_SHA" for arch in ("X86", "ARM", "DEB", "ARM_DEB") for kind in ("MANIFEST", "PROOF")), DIGEST)
    return {prefix: (int(env[f"{prefix}_ID"]), env[f"{prefix}_DIGEST"], f"{name}-{env['SOURCE_SHA']}-attempt-{attempt}")
            for prefix, name in prefixes.items()}


def check_artifacts(env, *, signed=False, repo_id=None):
    for prefix, (identifier, digest, name) in artifact_bindings(env, signed=signed).items():
        data = api_get(env, f"actions/artifacts/{identifier}")
        run = data.get("workflow_run") if isinstance(data, dict) else None
        if not (isinstance(data, dict) and data.get("id") == identifier and data.get("name") == name
                and data.get("digest") == f"sha256:{digest}" and data.get("expired") is False
                and isinstance(run, dict) and run.get("id") == int(env["GITHUB_RUN_ID"])
                and run.get("head_sha") == env["SOURCE_SHA"]
                and (repo_id is None or run.get("repository_id") == run.get("head_repository_id") == repo_id)):
            raise ValueError(f"The {prefix.lower()} artifact is missing or differs from the verified run, attempt or digest.")


def current_attempt(env, *, writing):
    run, attempt = (int(env[key]) for key in ("GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT"))
    sha = env["SOURCE_SHA"]
    tag = env["TAG"]
    route = f"actions/runs/{run}"
    data = api_get(env, route)
    if not isinstance(data, dict):
        raise ValueError("Could not verify the current release workflow run.")
    repo, head_repo = (data.get(key) or {} for key in ("repository", "head_repository"))
    paths = {WORKFLOW, f"{WORKFLOW}@{tag}", f"{WORKFLOW}@refs/tags/{tag}"}
    paths |= {f"{REPO}/{path}" for path in paths}
    if not (isinstance(repo, dict) and isinstance(head_repo, dict)
            and repo.get("full_name") == head_repo.get("full_name") == REPO and type(repo.get("id")) is int
            and repo["id"] > 0 and head_repo.get("id") == repo["id"]
            and data.get("id") == run and data.get("run_attempt") == attempt and data.get("head_sha") == sha
            and data.get("event") == "workflow_dispatch" and data.get("status") == "in_progress"
            and data.get("head_branch") in (tag, f"refs/tags/{tag}") and data.get("path") in paths):
        raise ValueError("The release workflow run, source or current attempt changed. Dispatch again.")
    page = api_get(env, f"{route}/attempts/{attempt}/jobs?per_page=100")
    jobs = page.get("jobs") if isinstance(page, dict) else None
    if not isinstance(jobs, list) or len(jobs) != page.get("total_count") or not all(isinstance(job, dict) for job in jobs):
        raise ValueError("GitHub did not return the complete job list for this attempt.")
    required = ("approved-source", *PACKAGE_JOBS, CANDIDATE_JOB, SIGN_JOB) + ((PROOF_JOB,) if writing else ())
    for name in required:
        matching = [job for job in jobs if job.get("name") == name]
        if len(matching) != 1:
            raise ValueError("All release prerequisites must pass on this attempt. Dispatch again.")
        job = matching[0]
        if not (job.get("run_id") == run and job.get("run_attempt", attempt) == attempt and job.get("head_sha") == sha
                and job.get("status") == "completed" and job.get("conclusion") == "success"):
            raise ValueError("All release prerequisites must pass on this attempt. Dispatch again.")
    return repo["id"]


def check_script(env, name, *args, message, output=None):
    # Do not print API diagnostics or response bodies from a credentialed step.
    try:
        result = subprocess.run(["bash", SCRIPTS / name, *args], env=env | {
            "GITHUB_OUTPUT": str(output or "/dev/null"), "GITHUB_STEP_SUMMARY": "/dev/null",
        }, capture_output=True, text=True, timeout=120, check=True)
    except (OSError, subprocess.SubprocessError):
        raise ValueError(message) from None
    return result.stdout.strip()


def check_source(env, scratch):
    with tempfile.TemporaryDirectory(dir=scratch) as temp:
        output = Path(temp) / "source"
        check_script(env, "approved-source.sh", env["SOURCE_SHA"], output=output,
                     message="Could not verify the live tag, reviewed source on main, or workspace version.")
        prerelease = str(env["TAG"] != f"v{env['VERSION']}").lower()
        expected = f"tag={env['TAG']}\nversion={env['VERSION']}\nprerelease={prerelease}\nsha={env['SOURCE_SHA']}\n"
        if output.read_text(encoding="ascii") != expected:
            raise ValueError("The admitted tag, workspace version or source commit changed.")


def check_ci(env):
    check_script(env, "require-tag-ci.sh", env["TAG"], env["SOURCE_SHA"], env["CI_RUN"], env["CI_ATTEMPT"],
                 message="The admitted tag CI run and attempt must still be current and successful. Dispatch again.")


def draft_environment(env, *, writing):
    binding = check_script(env, "sign-manifests.sh", "environment", "draft", *(["approved"] if writing else []),
                           message="Check that release-draft requires one user reviewer, blocks admin bypass, and allows only v* tags. The write job also requires approval.")
    if not re.fullmatch(rf"{POSITIVE}:{POSITIVE}", binding):
        raise ValueError("Could not confirm the release-draft environment and reviewer.")
    return binding


if __name__ == "__main__":
    import os
    try:
        check_artifacts(os.environ)
    except (ValueError, KeyError, OSError, subprocess.SubprocessError):
        sys.exit("Both package artifacts must exist on this run and match their recorded IDs, attempt and digests.")
