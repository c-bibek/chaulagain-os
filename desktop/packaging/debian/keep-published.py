#!/usr/bin/env python3
"""Puts the published package in place of each rebuild of a published version.

A snapshot's version changes only when something that goes into the package
changed (debian/build.sh --snapshot), so most of a build's packages come out
at the version the update server already has. A rebuild is never byte for
byte the same, and a version must always name the same file: APT and
PackageKit trust that an installed version needs no download. So for each
package in the output directories whose name, version and architecture are
published, this fetches the published .deb and puts it in place of the
rebuild. The server's InRelease must carry a good signature by the given key,
and every file is checked against the SHA-256 the signed indexes give it.

  debian/keep-published.py --key danphe.asc URL SUITE OUT...

URL is the repository's root, e.g. https://c-bibek.github.io/chaulagain-os/debian.
A server that has never published (HTTP 404) keeps nothing; any other
failure stops, so a rebuild never goes out under a published version.
"""

import argparse
import hashlib
import lzma
import os
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request


def fetch(url):
    with urllib.request.urlopen(url, timeout=120) as response:
        return response.read()


def signed_text(inrelease, key):
    """The text of a clearsigned InRelease, if the key's signature is good."""
    with tempfile.TemporaryDirectory() as home:
        env = dict(os.environ, GNUPGHOME=home)
        subprocess.run(["gpg", "--batch", "--quiet", "--import", key],
                       env=env, check=True, capture_output=True)
        signed = os.path.join(home, "InRelease")
        plain = os.path.join(home, "Release")
        with open(signed, "wb") as file:
            file.write(inrelease)
        result = subprocess.run(["gpg", "--batch", "--status-fd", "1", "--output", plain,
                                 "--decrypt", signed], env=env, capture_output=True)
        status = result.stdout.decode(errors="replace").splitlines()
        # The keyring holds only the given key, so a good signature is its.
        if result.returncode != 0 or not any(line.startswith("[GNUPG:] VALIDSIG ") for line in status):
            sys.exit("Error: the server's InRelease has no good signature by the given key")
        with open(plain, encoding="utf-8") as file:
            return file.read()


def release_hashes(release):
    """Path -> SHA-256 from the SHA256 section of a Release file."""
    hashes = {}
    section = False
    for line in release.splitlines():
        if not line.startswith(" "):
            section = line.strip() == "SHA256:"
            continue
        if section:
            digest, _size, path = line.split()
            hashes[path] = digest
    return hashes


def paragraphs(text):
    for block in text.split("\n\n"):
        fields = {}
        for line in block.splitlines():
            if line and not line[0].isspace() and ":" in line:
                name, value = line.split(":", 1)
                fields[name] = value.strip()
        if fields:
            yield fields


def checked(data, digest, what):
    if hashlib.sha256(data).hexdigest() != digest:
        sys.exit(f"Error: {what} doesn't match the SHA-256 the signed index gives it")
    return data


def deb_fields(path):
    out = subprocess.run(["dpkg-deb", "--field", path, "Package", "Version", "Architecture"],
                         check=True, capture_output=True, text=True).stdout
    fields = dict(line.split(": ", 1) for line in out.splitlines() if ": " in line)
    return fields["Package"], fields["Version"], fields["Architecture"]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--key", required=True, help="the repository's public signing key")
    parser.add_argument("url")
    parser.add_argument("suite")
    parser.add_argument("outs", nargs="+")
    args = parser.parse_args()
    base = args.url.rstrip("/")

    debs = []
    for out in args.outs:
        for name in sorted(os.listdir(out)):
            if name.endswith(".deb") and "-dbgsym_" not in name:
                debs.append(os.path.join(out, name))
    built = {path: deb_fields(path) for path in debs}

    try:
        inrelease = fetch(f"{base}/dists/{args.suite}/InRelease")
    except urllib.error.HTTPError as error:
        if error.code == 404:
            print(f"Nothing published at {base} yet; keeping every rebuild")
            return
        raise
    hashes = release_hashes(signed_text(inrelease, args.key))

    # The published packages of each architecture built here; packages for
    # all architectures are in each architecture's index.
    published = {}
    architectures = sorted({arch for _, _, arch in built.values() if arch != "all"}) or ["amd64"]
    for arch in architectures:
        index = f"main/binary-{arch}/Packages.xz"
        if index not in hashes:
            print(f"No {arch} packages published yet")
            continue
        packages = lzma.decompress(checked(fetch(f"{base}/dists/{args.suite}/{index}"),
                                           hashes[index], index)).decode()
        for fields in paragraphs(packages):
            key = (fields["Package"], fields["Version"], fields["Architecture"])
            published[key] = (fields["Filename"], fields["SHA256"])

    kept, new = [], []
    for path, key in built.items():
        if key not in published:
            new.append(f"{key[0]} {key[1]}")
            continue
        filename, digest = published[key]
        data = checked(fetch(f"{base}/{filename}"), digest, filename)
        with open(path, "wb") as file:
            file.write(data)
        kept.append(f"{key[0]} {key[1]}")

    print(f"Kept {len(kept)} published packages unchanged")
    print(f"New: {len(new)} packages")
    for line in sorted(new):
        print(f"  {line}")


if __name__ == "__main__":
    main()
