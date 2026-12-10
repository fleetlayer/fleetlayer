#!/usr/bin/env python3
"""Seeds for the attestation fuzz targets, from the test vectors.

Random bytes rarely get past X.509 and CBOR framing, so without seeds the fuzzer spends its time on the outer parsers.
These start it from real shapes: every chain and App Attest object in tests/fixtures/attestation-vectors.json, and
each Android leaf's KeyDescription and AttestationApplicationId. `scripts/on-dev fuzz` reads seeds/<target> beside the
corpus it grows (which stays on the build host). Run it again after the vectors change:

    python3 crates/fleetlayer-plane/fuzz/make_seeds.py
"""

import base64
import hashlib
import json
import pathlib
import shutil

HERE = pathlib.Path(__file__).resolve().parent
VECTORS = HERE.parent / "tests" / "fixtures" / "attestation-vectors.json"
KEY_DESCRIPTION_OID = bytes.fromhex("060a2b06010401d679020111")  # 1.3.6.1.4.1.11129.2.1.17, DER-encoded
APPLICATION_ID_TAG = bytes.fromhex("bf8545")  # [709] EXPLICIT, context-specific constructed


def unb64(text):
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


def tlv(data, at):
    """The header length, content length and total length of the DER element at `at`."""
    i = at + 1
    if data[at] & 0x1F == 0x1F:  # high tag number: base-128 digits, high bit set on all but the last
        while data[i] & 0x80:
            i += 1
        i += 1
    first = data[i]
    i += 1
    if first & 0x80:
        count = first & 0x7F
        length = int.from_bytes(data[i : i + count], "big")
        i += count
    else:
        length = first
    return i - at, length


def children(data):
    """The DER elements inside a constructed element's content, as byte strings with their headers."""
    out, at = [], 0
    while at < len(data):
        head, length = tlv(data, at)
        out.append(data[at : at + head + length])
        at += head + length
    return out


def content(element):
    head, length = tlv(element, 0)
    return element[head : head + length]


def key_description(leaf):
    """The KeyDescription in a certificate's extension, or None."""
    tbs = children(content(leaf))[0]
    for part in children(content(tbs)):
        if part[0] == 0xA3:  # [3] extensions
            for extension in children(content(children(content(part))[0])):
                fields = children(content(extension))
                if fields[0] == KEY_DESCRIPTION_OID:
                    return content(fields[-1])
    return None


def application_ids(description):
    """Every AttestationApplicationId's bytes in a KeyDescription's two authorization lists."""
    found = []
    for authorizations in children(content(description))[6:8]:
        for tag in children(content(authorizations)):
            if tag.startswith(APPLICATION_ID_TAG):
                found.append(content(content(tag)))
    return found


def write(target, seeds):
    folder = HERE / "seeds" / target
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir(parents=True)
    for seed in seeds:
        (folder / hashlib.sha1(seed).hexdigest()).write_bytes(seed)  # libFuzzer's own naming
    print(f"{target}: {len(set(seeds))} seeds")


def main():
    cases = json.loads(VECTORS.read_text())["cases"]
    chains, objects, descriptions = [], [], []
    for case in cases:
        attestation = case.get("attestation") or {}
        if attestation.get("format") == "android-key":
            certificates = [unb64(c) for c in attestation["chain"]]
            chains.append(b"\xff\x00\xff".join(certificates))
            try:
                description = key_description(certificates[0])
            except (IndexError, ValueError):
                description = None  # a vector whose leaf is broken on purpose
            if description:
                descriptions.append(description)
                descriptions.extend(application_ids(description))
        elif attestation.get("format") == "apple-app-attest":
            objects.append(unb64(attestation["object"]))
    write("android_chain", chains)
    write("apple_object", objects)
    write("key_description", descriptions)


if __name__ == "__main__":
    main()
