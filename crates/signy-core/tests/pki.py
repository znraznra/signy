"""A throwaway certificate authority for testing PAdES, on this computer only.

    python pki.py make DIR     create the CA, signer and timestamp certificates and a CRL
    python pki.py revoke DIR   revoke the signer certificate and reissue the CRL
    python pki.py serve DIR    serve the CRL and an RFC 3161 timestamp server
    python pki.py check DIR F  check every signature in PDF F with OpenSSL

Needs `openssl` on PATH. Nothing here is trusted by Windows, and nothing should be.
"""
import http.server
import pathlib
import re
import subprocess
import sys

PORT = 8971
PASSWORD = "signy-test"
CRL_URL = f"http://127.0.0.1:{PORT}/ca.crl"

CONFIG = f"""
[req]
distinguished_name = dn
[dn]
[v3_ca]
basicConstraints = critical,CA:TRUE
keyUsage = critical,keyCertSign,cRLSign
subjectKeyIdentifier = hash
[v3_signer]
basicConstraints = CA:FALSE
keyUsage = critical,digitalSignature,nonRepudiation
crlDistributionPoints = URI:{CRL_URL}
subjectKeyIdentifier = hash
authorityKeyIdentifier = keyid
[v3_tsa]
basicConstraints = CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,timeStamping
crlDistributionPoints = URI:{CRL_URL}
authorityKeyIdentifier = keyid
[ca]
default_ca = test_ca
[test_ca]
database = index.txt
crlnumber = crlnumber
default_md = sha256
default_crl_days = 30
certificate = ca.pem
private_key = ca.key
[tsa]
default_tsa = test_tsa
[test_tsa]
serial = tsaserial
signer_cert = tsa.pem
signer_key = tsa.key
certs = ca.pem
signer_digest = sha256
default_policy = 1.2.3.4.1
digests = sha256
ess_cert_id_alg = sha256
"""


def run(folder, *args):
    return subprocess.run(["openssl", *args], cwd=folder, check=True, capture_output=True)


def make_crl(folder):
    run(folder, "ca", "-config", "pki.cnf", "-gencrl", "-out", "ca.crl.pem")
    run(folder, "crl", "-in", "ca.crl.pem", "-outform", "DER", "-out", "ca.crl")


def issue(folder, name, subject, section, key=("-newkey", "rsa:2048")):
    run(folder, "req", "-config", "pki.cnf", "-new", *key, "-nodes", "-keyout", f"{name}.key", "-out", f"{name}.csr",
        "-utf8", "-subj", subject)
    run(folder, "x509", "-req", "-in", f"{name}.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial",
        "-days", "3000", "-sha256", "-extfile", "pki.cnf", "-extensions", section, "-out", f"{name}.pem")
    run(folder, "pkcs12", "-export", "-inkey", f"{name}.key", "-in", f"{name}.pem", "-certfile", "ca.pem",
        "-out", f"{name}.p12", "-passout", f"pass:{PASSWORD}")


def make(folder):
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "pki.cnf").write_text(CONFIG)
    (folder / "index.txt").write_text("")
    (folder / "index.txt.attr").write_text("unique_subject = no\n")
    (folder / "crlnumber").write_text("01\n")
    (folder / "tsaserial").write_text("01\n")
    run(folder, "req", "-config", "pki.cnf", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "ca.key",
        "-out", "ca.pem", "-days", "3650", "-subj", "/CN=Signy Test CA", "-extensions", "v3_ca")
    issue(folder, "signer", "/CN=Signy Test Signer", "v3_signer")
    issue(folder, "ec", "/CN=Signy Test 山田", "v3_signer", ("-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256"))
    issue(folder, "tsa", "/CN=Signy Test TSA", "v3_tsa")
    make_crl(folder)


class Handler(http.server.BaseHTTPRequestHandler):
    folder: pathlib.Path

    def reply(self, content_type, body):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.reply("application/pkix-crl", (self.folder / "ca.crl").read_bytes())

    def do_POST(self):
        query = self.rfile.read(int(self.headers["Content-Length"]))
        (self.folder / "query.tsq").write_bytes(query)
        run(self.folder, "ts", "-reply", "-config", "pki.cnf", "-queryfile", "query.tsq", "-out", "reply.tsr")
        self.reply("application/timestamp-reply", (self.folder / "reply.tsr").read_bytes())

    def log_message(self, *args):
        pass


def check(folder, pdf_path):
    """Independent check: OpenSSL verifies each signature over the bytes its ByteRange names."""
    pdf = pathlib.Path(pdf_path).read_bytes()
    ok = True
    ranges = re.findall(rb"/ByteRange\s*\[\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s*\]", pdf)
    for number, found in enumerate(ranges, 1):
        a, b, c, d = map(int, found)
        data = pdf[a:a + b] + pdf[c:c + d]
        raw = bytes.fromhex(pdf[b + 1:c - 1].decode())
        count = raw[1] & 0x7F
        raw = raw[:2 + count + int.from_bytes(raw[2:2 + count], "big")]
        (folder / "check.bin").write_bytes(data)
        (folder / "check.der").write_bytes(raw)
        # A document timestamp is a bare token; a signature is a CAdES SignedData.
        is_stamp = bytes.fromhex("060b2a864886f70d0109100104") in raw[:80]
        if is_stamp:
            args = ["ts", "-verify", "-data", "check.bin", "-in", "check.der", "-token_in", "-CAfile", "ca.pem"]
        else:
            args = ["cms", "-verify", "-binary", "-cades", "-inform", "DER", "-in", "check.der", "-content", "check.bin",
                    "-CAfile", "ca.pem", "-purpose", "any", "-out", "check.out"]
        result = subprocess.run(["openssl", *args], cwd=folder, capture_output=True)
        label = "document timestamp" if is_stamp else "signature"
        print(f"  openssl {label} {number}: {'OK' if result.returncode == 0 else 'FAILED ' + result.stderr.decode()[-300:]}")
        ok &= result.returncode == 0
    if not ranges:
        print("  no signatures found")
    return ok and bool(ranges)


if __name__ == "__main__":
    command, folder = sys.argv[1], pathlib.Path(sys.argv[2]).resolve()
    if command == "make":
        make(folder)
    elif command == "revoke":
        run(folder, "ca", "-config", "pki.cnf", "-revoke", "signer.pem")
        make_crl(folder)
    elif command == "serve":
        Handler.folder = folder
        http.server.HTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
    elif command == "check":
        sys.exit(0 if all([check(folder, p) for p in sys.argv[3:]]) else 1)
