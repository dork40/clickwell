#!/usr/bin/env python3
"""Write cargo-sources.json, so flatpak-builder can build offline, from Cargo.lock."""
import json
import tomllib
from pathlib import Path

here = Path(__file__).resolve().parent
lock = tomllib.loads((here / "../../Cargo.lock").read_text())
out = []
for p in lock["package"]:
    if "checksum" not in p:
        continue  # our own crates
    name, dest = f"{p['name']}-{p['version']}", f"cargo/vendor/{p['name']}-{p['version']}"
    out.append({"type": "archive", "archive-type": "tar-gzip", "sha256": p["checksum"], "dest": dest,
                "url": f"https://static.crates.io/crates/{p['name']}/{name}.crate"})
    out.append({"type": "inline", "contents": json.dumps({"package": p["checksum"], "files": {}}), "dest": dest,
                "dest-filename": ".cargo-checksum.json"})
out.append({"type": "inline", "dest": "cargo", "dest-filename": "config.toml",
            "contents": '[source.vendored]\ndirectory = "cargo/vendor"\n[source.crates-io]\nreplace-with = "vendored"\n'})
(here / "cargo-sources.json").write_text(json.dumps(out, indent=1))
print(len(out) // 2, "crates")
