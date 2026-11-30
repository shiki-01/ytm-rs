#!/usr/bin/env python3
"""Revoke the CI-generated iOS development certificates via the App Store Connect API.

Background: the CI runner starts from a clean macOS image every time, so
`-allowProvisioningUpdates` has Xcode mint a brand new development certificate on each
run. Left alone, these pile up until Apple's per-type issuance cap is hit and the
archive step fails with "maximum number of certificates generated". This script only
deletes development certificates (certificateType IOS_DEVELOPMENT / DEVELOPMENT) whose
name or display name contains "Created via API" -- the marker Xcode's automatic
signing uses, so a certificate a person created by hand in Xcode is left alone. The
distribution certificate (used for the App Store export) is cloud-managed by Apple and
is never touched here.

Environment: ASC_KEY_ID / ASC_ISSUER_ID / ASC_KEY_PATH (path to the .p8 private key).
Arguments: --dry-run   list what would be revoked without revoking anything.
"""
import base64
import json
import os
import subprocess
import sys
import time
import urllib.error
import urllib.request

API = "https://api.appstoreconnect.apple.com"
MARKER = "Created via API"


def b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def der_to_raw(der: bytes, size: int = 32) -> bytes:
    """Convert openssl's DER-encoded ECDSA signature (SEQUENCE { INTEGER r, INTEGER s })
    into the raw r||s format a JWT signature needs."""
    assert der[0] == 0x30
    pos = 2 if der[1] < 0x80 else 2 + (der[1] & 0x7F)
    parts = []
    for _ in range(2):
        assert der[pos] == 0x02
        length = der[pos + 1]
        value = der[pos + 2 : pos + 2 + length]
        parts.append(value.lstrip(b"\x00").rjust(size, b"\x00"))
        pos += 2 + length
    return parts[0] + parts[1]


def make_token(key_id: str, issuer_id: str, key_path: str) -> str:
    header = {"alg": "ES256", "kid": key_id, "typ": "JWT"}
    now = int(time.time())
    payload = {"iss": issuer_id, "iat": now, "exp": now + 600, "aud": "appstoreconnect-v1"}
    signing_input = (
        b64url(json.dumps(header, separators=(",", ":")).encode())
        + "."
        + b64url(json.dumps(payload, separators=(",", ":")).encode())
    )
    der = subprocess.run(
        ["openssl", "dgst", "-sha256", "-sign", key_path],
        input=signing_input.encode(),
        capture_output=True,
        check=True,
    ).stdout
    return signing_input + "." + b64url(der_to_raw(der))


def request(method: str, path: str, token: str):
    req = urllib.request.Request(API + path, method=method)
    req.add_header("Authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(req, timeout=60) as res:
            body = res.read()
            return json.loads(body) if body else {}
    except urllib.error.HTTPError as e:
        detail = e.read().decode(errors="replace")
        sys.exit(f"API error {e.code} {method} {path}: {detail}")


def main() -> None:
    dry_run = "--dry-run" in sys.argv
    token = make_token(
        os.environ["ASC_KEY_ID"], os.environ["ASC_ISSUER_ID"], os.environ["ASC_KEY_PATH"]
    )
    listing = request(
        "GET",
        "/v1/certificates?filter[certificateType]=IOS_DEVELOPMENT,DEVELOPMENT&limit=200",
        token,
    )
    certs = listing.get("data", [])
    print(f"Development certificates: {len(certs)}")
    targets = []
    for c in certs:
        a = c.get("attributes", {})
        label = f"{a.get('name')} / {a.get('displayName')} / {a.get('certificateType')} / expires {a.get('expirationDate')}"
        is_ci = MARKER in (a.get("name") or "") or MARKER in (a.get("displayName") or "")
        print(f"  {'[CI]' if is_ci else '[skip]'} {c['id']} {label}")
        if is_ci:
            targets.append(c["id"])
    if dry_run:
        print(f"dry-run: {len(targets)} certificate(s) would be revoked (not revoking)")
        return
    for cert_id in targets:
        request("DELETE", f"/v1/certificates/{cert_id}", token)
        print(f"Revoked: {cert_id}")
    print(f"Revoked {len(targets)} certificate(s)")


if __name__ == "__main__":
    main()
