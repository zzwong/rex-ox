"""Verify update candidates that the release workflow signed from a rehearsal tag.

Only a private dev-profile test helper renders this module in, through
make-release-installer.py --test-status-helper with the rehearsal discovery
policy. The helper compiled into a release build never contains it.
"""

import re

from release_discovery_trust import FULCIO_OID, POLICY_ERROR, SIGNERS, Signer, _der_utf8, _extension_values
from release_verify import BUNDLE_ERROR, PRODUCTION_REPOSITORY, PRODUCTION_ROOT_SHA256, PRODUCTION_WORKFLOW


PROFILE = "rehearsal"
RULE = "refs/tags/rehearsal-linux-*"
REF = re.compile(r"refs/tags/rehearsal-linux-[0-9]{1,64}")


class RehearsalSigner(Signer):
    def check_policy(self, policy):
        # The real release workflow signs rehearsal candidates, so only the
        # public Sigstore root and that workflow can stand behind them.
        if policy["workflow"] != PRODUCTION_WORKFLOW or policy["trusted_root_sha256"] != PRODUCTION_ROOT_SHA256:
            raise ValueError(POLICY_ERROR)

    def signing_ref(self, tag, leaf):
        """Return the rehearsal ref the leaf claims.

        The listing names the candidate's version, but the workflow signed it
        from a rehearsal-linux-<digits> tag. This claim is read before Cosign
        authenticates the leaf, so it only chooses the exact identity Cosign
        must then find in the certificate.
        """
        try:
            claim = _extension_values(leaf)[f"{FULCIO_OID}.14"]
            ref = claim[2:].decode("ascii")
            if claim != _der_utf8(ref) or not REF.fullmatch(ref):
                raise ValueError
        except (ValueError, KeyError):
            raise ValueError(BUNDLE_ERROR) from None
        return ref


# A rehearsal install's first release comes from the fixture installer, so
# its enrollment, floor and admissions are a test install's.
SIGNERS[PROFILE] = RehearsalSigner(PRODUCTION_REPOSITORY, RULE, "test")
