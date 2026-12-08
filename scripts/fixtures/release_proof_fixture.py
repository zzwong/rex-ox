"""Disposable CA, certificate log and Rekor v1 for release-proof tests only."""

from base64 import b64encode, encodebytes
from datetime import datetime, timezone
from hashlib import sha256
import json
from pathlib import Path
import struct
import subprocess


ISSUER = "https://token.actions.githubusercontent.com"
REPOSITORY = "release-fixture/rex-ox"
WORKFLOW = ".github/workflows/sign-release.yml"
START = "20240101000000Z"
END = "20240102000000Z"
SIGNED = int(datetime(2024, 1, 1, 12, tzinfo=timezone.utc).timestamp())
BUNDLE_TYPE = "application/vnd.dev.sigstore.bundle.v0.3+json"
ROOT_TYPE = "application/vnd.dev.sigstore.trustedroot+json;version=0.1"


def b64(data):
    return b64encode(data).decode("ascii")


def canonical(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":")).encode()


def digest(data):
    return sha256(data).digest()


def tlv_bounds(data, pos):
    size = data[pos + 1]
    if size < 128:
        return pos + 2, pos + 2 + size
    width = size - 128
    start = pos + 2 + width
    return start, start + int.from_bytes(data[pos + 2:start], "big")


def der_children(sequence):
    pos, stop = tlv_bounds(sequence, 0)
    while pos < stop:
        _, end = tlv_bounds(sequence, pos)
        yield sequence[pos:end]
        pos = end


def der(tag, data):
    size = len(data)
    if size < 128:
        return bytes((tag, size)) + data
    length = size.to_bytes((size.bit_length() + 7) // 8, "big")
    return bytes((tag, 128 | len(length))) + length + data


class Authority:
    def __init__(self, path):
        self.path = Path(path)
        self.path.mkdir()
        (self.path / "index").touch()
        (self.path / "serial").write_text("0100\n")
        (self.path / "ca.cnf").write_text("""[ ca ]
default_ca = fixture
[ fixture ]
database = index
serial = serial
new_certs_dir = .
default_md = sha256
policy = names
unique_subject = no
[ names ]
commonName = supplied
""")
        self.key("ca")
        self.key("rekor")
        self.key("ct")
        self.key("leaf")
        self.openssl("req", "-new", "-key", "ca.key", "-subj", "/CN=Release Fixture CA", "-out", "ca.csr")
        self.openssl("req", "-x509", "-key", "ca.key", "-in", "ca.csr", "-out", "bootstrap.pem")
        self.issue("ca", "ca", "basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\n"
                   "subjectKeyIdentifier=hash\n", "20230101000000Z", "20350101000000Z",
                   ca="bootstrap.pem", extra=("-selfsign",))
        self.openssl("req", "-new", "-key", "leaf.key", "-subj", "/CN=Release Fixture Leaf", "-out", "leaf.csr")

    def openssl(self, *args, data=None):
        result = subprocess.run(["openssl", *args], cwd=self.path, input=data, capture_output=True)
        if result.returncode:
            raise RuntimeError(result.stderr.decode())
        return result.stdout

    def key(self, name):
        self.openssl("genpkey", "-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-256", "-out", f"{name}.key")

    def public(self, name):
        return self.openssl("pkey", "-in", f"{name}.key", "-pubout", "-outform", "DER")

    def sign(self, name, data):
        return self.openssl("dgst", "-sha256", "-sign", f"{name}.key", data=data)

    def issue(self, csr, name, extensions, before, after, *, ca="ca.pem", extra=()):
        (self.path / "extensions.cnf").write_text(extensions)
        self.openssl("ca", "-batch", "-notext", "-config", "ca.cnf", "-cert", ca, "-keyfile", "ca.key",
                     "-in", f"{csr}.csr", "-out", f"{name}.pem", "-startdate", before, "-enddate", after,
                     "-extfile", "extensions.cnf", *extra)
        return self.openssl("x509", "-in", f"{name}.pem", "-outform", "DER")

    def log(self, name):
        key = self.public(name)
        return {"baseUrl": f"https://{name}.example.invalid", "hashAlgorithm": "SHA2_256",
                "publicKey": {"rawBytes": b64(key), "keyDetails": "PKIX_ECDSA_P256_SHA_256",
                              "validFor": {"start": "2023-01-01T00:00:00Z", "end": "2035-01-01T00:00:00Z"}},
                "logId": {"keyId": b64(digest(key))}}

    def ca(self):
        cert = self.openssl("x509", "-in", "ca.pem", "-outform", "DER")
        return {"subject": {"commonName": "Release Fixture CA"}, "uri": "https://ca.example.invalid",
                "certChain": {"certificates": [{"rawBytes": b64(cert)}]},
                "validFor": {"start": "2023-01-01T00:00:00Z", "end": "2035-01-01T00:00:00Z"}}

    def duplicate_source(self, cert):
        # OpenSSL's config replaces extensions with the same OID. Duplicate the
        # already encoded fixture extension, then sign the resulting certificate.
        tbs, algorithm, _ = der_children(cert)
        *fields, explicit = der_children(tbs)
        assert explicit[0] == 0xa3
        extensions = list(der_children(next(der_children(explicit))))
        source, = (ext for ext in extensions if next(der_children(ext)) == bytes.fromhex("060a2b0601040183bf30010d"))
        fields.append(der(0xa3, der(0x30, b"".join([*extensions, source]))))
        tbs = der(0x30, b"".join(fields))
        return der(0x30, tbs + algorithm + der(0x03, b"\x00" + self.sign("ca", tbs)))

    def leaf(self, repo, workflow, tag, issuer, commit, source_ref, source_repo, fulcio_claims, with_sct, duplicate):
        ref = f"refs/tags/{tag}"
        identity = f"https://github.com/{repo}/{workflow}@{ref}"
        extensions = ("basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\n"
                      f"extendedKeyUsage=codeSigning\nsubjectAltName=URI:{identity}\n")
        claims = {oid: f"DER:{value.encode().hex()}" for oid, value in
                  {3: commit, 5: source_repo, 6: source_ref}.items()}
        claims[8] = f"ASN1:UTF8String:{issuer}"
        if source_repo == "zzwong/rex-ox":
            claims.update({11: "ASN1:UTF8String:github-hosted", 15: "ASN1:UTF8String:1486766547",
                           17: "ASN1:UTF8String:6979793"})
        claims.update(fulcio_claims or {})
        for oid, encoding in claims.items():
            if encoding is not None:
                extensions += f"1.3.6.1.4.1.57264.1.{oid}={encoding}\n"

        def issue_leaf(name, ext):
            cert = self.issue("leaf", name, ext, START, END)
            if duplicate:
                cert = self.duplicate_source(cert)
                (self.path / f"{name}.pem").write_bytes(
                    b"-----BEGIN CERTIFICATE-----\n" + encodebytes(cert) + b"-----END CERTIFICATE-----\n")
            return cert

        if not with_sct:
            return issue_leaf("leaf", extensions)
        # Preserve the serial and all other TBS fields when embedding the SCT.
        state = {name: (self.path / name).read_bytes() for name in ("index", "serial")}
        precert = issue_leaf("pre", extensions)
        for name, data in state.items():
            (self.path / name).write_bytes(data)
        tbs = next(der_children(precert))
        stamp = struct.pack(">Q", SIGNED * 1000)
        entry = b"\x00\x00" + stamp + b"\x00\x01" + digest(self.public("ca"))
        entry += len(tbs).to_bytes(3, "big") + tbs + b"\x00\x00"
        signature = self.sign("ct", entry)
        sct = b"\x00" + digest(self.public("ct")) + stamp + b"\x00\x00\x04\x03"
        sct += struct.pack(">H", len(signature)) + signature
        sct_list = struct.pack(">HH", len(sct) + 2, len(sct)) + sct
        extensions += f"1.3.6.1.4.1.11129.2.4.2=DER:04{len(sct_list):02x}{sct_list.hex()}\n"
        return issue_leaf("leaf", extensions)

    def bundle(self, data, tag="v1.2.3", *, repo=REPOSITORY, workflow=WORKFLOW, issuer=ISSUER,
               commit="a" * 40, source_ref=None, source_repo=None, signed=SIGNED, log=None, fulcio_claims=None,
               sct=True, duplicate=False, log_index=0):
        log = log or self
        cert = self.leaf(repo, workflow, tag, issuer, commit, source_ref or f"refs/tags/{tag}", source_repo or repo,
                         fulcio_claims, sct, duplicate)
        signature = self.sign("leaf", data)
        kind = {"kind": "hashedrekord", "version": "0.0.1"}
        body = canonical({"apiVersion": "0.0.1", "kind": "hashedrekord", "spec": {
            "data": {"hash": {"algorithm": "sha256", "value": digest(data).hex()}},
            "signature": {"content": b64(signature),
                          "publicKey": {"content": b64((self.path / "leaf.pem").read_bytes())}},
        }})
        key_id = digest(log.public("rekor"))
        set_data = canonical({"body": b64(body), "integratedTime": signed, "logID": key_id.hex(), "logIndex": log_index})
        # Two leaves give a real inclusion path, not only a single-leaf checkpoint.
        # The proof index is within this tree. A sharded log gives the entry a
        # global index across shards, which only the signed entry timestamp covers.
        other = digest(b"\x00unused fixture entry")
        root = digest(b"\x01" + digest(b"\x00" + body) + other)
        note = f"rekor.example.invalid - 123\n2\n{b64(root)}\n"
        checkpoint = note + f"\n— rekor.example.invalid {b64(key_id[:4] + log.sign('rekor', note.encode()))}\n"
        proof = {"logIndex": "0", "rootHash": b64(root), "treeSize": "2", "hashes": [b64(other)],
                 "checkpoint": {"envelope": checkpoint}}
        return {"mediaType": BUNDLE_TYPE, "verificationMaterial": {"certificate": {"rawBytes": b64(cert)},
                 "tlogEntries": [{"logIndex": str(log_index), "logId": {"keyId": b64(key_id)}, "kindVersion": kind,
                                  "integratedTime": str(signed), "canonicalizedBody": b64(body),
                                  "inclusionPromise": {"signedEntryTimestamp": b64(log.sign("rekor", set_data))},
                                  "inclusionProof": proof}]}, "messageSignature": {
            "messageDigest": {"algorithm": "SHA2_256", "digest": b64(digest(data))}, "signature": b64(signature)}}


def trusted_root(*authorities):
    return canonical({"mediaType": ROOT_TYPE, "tlogs": [ca.log("rekor") for ca in authorities],
                      "ctlogs": [ca.log("ct") for ca in authorities], "certificateAuthorities": [ca.ca() for ca in authorities]})


def fixture_discovery_trust(authority, **changes):
    from release_discovery_trust import DiscoveryTrust

    root = trusted_root(authority)
    template = json.loads(Path(__file__).with_name("discovery-proof-policy.json").read_bytes())
    policy = canonical(template | {"trusted_root_sha256": digest(root).hex()} | changes)
    return DiscoveryTrust("test", policy, root, digest(policy).hex())
