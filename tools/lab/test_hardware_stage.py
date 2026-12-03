import os
import subprocess
import tempfile
import unittest
from pathlib import Path

STAGE = Path(__file__).resolve().parent / "hardware/stage-rex.sh"
EXISTING = b"session:00000000-0000-0000-0000-000000000001"
CREATED = b"session:00000000-0000-0000-0000-000000000002"


class RexStageTests(unittest.TestCase):
    def stage(self, response, *, create_status=0, copy_status=0):
        root = Path(self.enterContext(tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR") or "/var/tmp")))
        (root / "reply").write_bytes(response)
        script = r'''
set -eu
. "$1"
work=$2
create_status=$3
copy_status=$4
session_name=rex-ox-stage-test
session_id=
check_destination=true
server=unused
bundle=unused
remote_home=unused
checkpoint() { :; }
rex_remote() {
    case "$3" in
        new) cat "$work/reply"; return "$create_status";;
        capture) printf 'capture %s\n' "$6" >&2; printf 'kit destination ready\n';;
        kill) printf 'kill %s\n' "$4" >&2;;
        *) exit 2;;
    esac
}
timeout() {
    for arg in "$@"; do last=$arg; done
    printf 'copy %s\n' "$last" >&2
    return "$copy_status"
}
trap 'rex_stage_cleanup "$session_id" "$session_name"' EXIT
rex_stage "$session_name" "$check_destination" "$work" "$server" "$bundle" "$remote_home"
'''
        result = subprocess.run(["sh", "-c", script, "stage-test", str(STAGE), str(root),
                                 str(create_status), str(copy_status)], capture_output=True, timeout=10)
        actions = [line for line in result.stderr.splitlines() if line.startswith((b"capture ", b"copy ", b"kill "))]
        return result, actions

    def test_ambiguous_or_non_id_reply_never_touches_a_session(self):
        for response in (EXISTING + b"\n" + CREATED + b"\n", CREATED + b"\n\n", CREATED + b"\nwarning\n",
                         CREATED + b"\x00", b"warning\n" + CREATED, b"", b"session:"):
            with self.subTest(response=response):
                result, actions = self.stage(response)
                self.assertEqual(result.returncode, 1)
                self.assertIn(b"rex-ox-stage-test; no copy or deletion attempted", result.stderr)
                self.assertEqual(actions, [])

    def test_timed_out_create_does_not_trust_even_a_complete_id(self):
        result, actions = self.stage(CREATED + b"\n", create_status=124)
        self.assertEqual(result.returncode, 1)
        self.assertIn(b"rex-ox-stage-test; no copy or deletion attempted", result.stderr)
        self.assertEqual(actions, [])

    def test_single_id_is_used_for_capture_copy_and_cleanup_even_on_copy_timeout(self):
        for response, status in ((CREATED + b"\n", 0), (CREATED, 124)):
            with self.subTest(status=status):
                result, actions = self.stage(response, copy_status=status)
                self.assertEqual(result.returncode, status, result.stderr)
                self.assertEqual(actions, [verb + b" " + CREATED for verb in (b"capture", b"copy", b"kill")])
