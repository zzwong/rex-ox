import os
import socket
import stat
import unittest

from socket_fixture import socket_directory


class SocketFixtureTests(unittest.TestCase):
    def test_fallback_counts_bytes_and_removes_distinct_roots_on_failure(self):
        with socket_directory("peer.sock", parent="/var/tmp") as scratch:
            deep = scratch / ("é" * 41)
            deep.mkdir()
            self.assertLess(len(str(deep)), 107)
            self.assertGreater(len(os.fsencode(deep)), 107)
            with socket_directory("peer.sock", parent=deep) as first:
                self.assertEqual(first.parent.as_posix(), "/var/tmp")
                with self.assertRaisesRegex(RuntimeError, "fixture failed"):
                    with socket_directory("peer.sock", parent=deep) as second:
                        self.assertNotEqual(first, second)
                        for root in (first, second):
                            self.assertEqual(stat.S_IMODE(root.stat().st_mode), 0o700)
                            with socket.socket(socket.AF_UNIX) as listener:
                                listener.bind(str(root / "peer.sock"))
                        raise RuntimeError("fixture failed")
                self.assertFalse(second.exists())
                self.assertTrue((first / "peer.sock").is_socket())
            self.assertFalse(first.exists())
            self.assertEqual(list(deep.iterdir()), [])
