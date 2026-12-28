#!/usr/bin/env python3
"""Complete a CycloneDX file from `cargo cyclonedx` for one built binary.

usage: sbom.py <raw.cdx.json> <binary> <out.cdx.json>

The generator reads the manifests before anything is built. This adds what only the build
knows: the file's name and SHA-512, and that it is executable (the property names are those of
BSI TR-03183-2). It also states the document's scope, and removes the build machine's paths.
"""

import hashlib
import json
import sys
from pathlib import Path

REPOSITORY = "https://github.com/hupe1980/cim-kit"

SCOPE = (
    "Every crate resolved from Cargo.lock for this target and feature set, build "
    "dependencies included. The Rust standard library, the C runtime and the operating "
    "system are not listed. Vulnerabilities are not part of this document."
)


def main() -> None:
    raw, binary, out = map(Path, sys.argv[1:4])
    bom = json.loads(raw.read_text(encoding="utf-8"))
    component = bom["metadata"]["component"]

    local = component["bom-ref"]
    purl = f"pkg:cargo/cim-kit@{component['version']}"
    component["purl"] = purl
    component.pop("authors", None)
    component["hashes"] = [
        {"alg": "SHA-512", "content": hashlib.sha512(binary.read_bytes()).hexdigest()}
    ]
    component["properties"] = [
        {"name": "bsi:component:filename", "value": binary.name},
        {"name": "bsi:component:executable", "value": "executable"},
        {"name": "bsi:component:archive", "value": "no archive"},
        {"name": "bsi:component:structured", "value": "unstructured"},
    ]
    bom["metadata"].pop("authors", None)
    bom["metadata"]["manufacturer"] = {"name": "cim-kit", "url": [REPOSITORY]}
    bom["metadata"].setdefault("properties", []).append(
        {"name": "cim-kit:sbom:scope", "value": SCOPE}
    )

    text = json.dumps(bom, indent=2, ensure_ascii=False).replace(local, purl)
    if "file://" in text:
        sys.exit("a path of the build machine is left in the document")
    unhashed = [c["name"] for c in bom["components"] if not c.get("hashes")]
    if not bom["components"] or unhashed:
        sys.exit(f"components without a checksum: {unhashed or 'there are none at all'}")
    out.write_text(text + "\n", encoding="utf-8")
    print(f"{out}: {len(bom['components'])} components")


if __name__ == "__main__":
    main()
