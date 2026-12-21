import io
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch

from terminal_drop_probe import archive


class TerminalDropArchiveTests(unittest.TestCase):
    def test_archive_drops_owner_metadata_from_every_member(self):
        original = tarfile.TarFile.gettarinfo

        def with_synthetic_owner(tar, *args, **kwargs):
            member = original(tar, *args, **kwargs)
            member.uid, member.gid = 1234, 5678
            member.uname, member.gname = "fixture-user", "fixture-group"
            return member

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp) / "folder"
            child = root / "child"
            child.mkdir(parents=True)
            (root / "empty").mkdir()
            (child / "note.txt").write_bytes(b"Synthetic note\n")
            with patch.object(tarfile.TarFile, "gettarinfo", with_synthetic_owner):
                payload = archive(root)

        with tarfile.open(fileobj=io.BytesIO(payload)) as tar:
            members = {member.name: member for member in tar}
            self.assertEqual(set(members), {"folder", "folder/child", "folder/empty", "folder/child/note.txt"})
            for name, member in members.items():
                with self.subTest(member=name):
                    self.assertEqual((member.uid, member.gid, member.uname, member.gname), (0, 0, "", ""))
            self.assertEqual(tar.extractfile(members["folder/child/note.txt"]).read(), b"Synthetic note\n")
