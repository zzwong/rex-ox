"""Verify release manifest files against the committed Sigstore root."""

from pathlib import Path
import shutil
import subprocess

REPOSITORY = "zzwong/rex-ox"
WORKFLOW = ".github/workflows/release-linux.yml"
ROOT = Path(__file__).resolve().with_name("sigstore-trusted-root.json")
ROOT_SHA256 = "6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66"


def verify_blob(manifest, bundle, tag, root, *, commit=None, repository=REPOSITORY):
    cosign = shutil.which("cosign")
    if cosign is None:
        raise ValueError("Install a supported Cosign on PATH to verify release manifests.")
    ref = f"refs/tags/{tag}"
    claims = ["--certificate-github-workflow-repository", repository, "--certificate-github-workflow-ref", ref]
    if commit is not None:
        claims += ["--certificate-github-workflow-sha", commit]
    try:
        # Use only the explicit local trust root, without ambient Cosign settings or credentials.
        result = subprocess.run(
            [cosign, "verify-blob", "--trusted-root", root, "--bundle", bundle,
             "--certificate-identity", f"https://github.com/{repository}/{WORKFLOW}@{ref}",
             "--certificate-oidc-issuer", "https://token.actions.githubusercontent.com", *claims, "--", manifest],
            env={"LC_ALL": "C"}, stdin=subprocess.DEVNULL, capture_output=True, timeout=30,
        )
    except (OSError, subprocess.TimeoutExpired):
        raise ValueError("Cosign could not run. Check the installed verifier.") from None
    if result.returncode:
        raise ValueError(f"The proof for {Path(manifest).name} could not be verified by Cosign for {tag}.")
