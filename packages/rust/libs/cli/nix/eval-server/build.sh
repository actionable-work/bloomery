#!/usr/bin/env bash
# Run from the repository root. Reuse the exact serde_json already locked for bloomery-nix.
set -euo pipefail
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/cargo-target/bloomery}"
src=$(dirname "$0")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
out=${1:?provide an output binary path}
libs='let pkgs = (builtins.getFlake ("path:" + toString ./.)).inputs.nixpkgs.legacyPackages.x86_64-linux;
  in assert pkgs.nix.version == "2.35.6"; pkgs.nix.libs'
nix build --no-link --impure --expr "let libs = ($libs); in [ libs.nix-flake-c.dev libs.nix-flake.dev ]"
nix eval --impure --json --expr "builtins.mapAttrs (_: x: [ x.outPath x.dev.outPath ]) ($libs)" >"$tmp/libs"
python3 - "$tmp" <<'PY'
import json, sys
from pathlib import Path

root = Path(sys.argv[1])
seen = set()
def include(path):
    if path in seen:
        return
    seen.add(path)
    print("-I" + path + "/include", file=headers)
    propagated = Path(path) / "nix-support/propagated-build-inputs"
    if propagated.exists():
        for item in propagated.read_text().split():
            include(item)

with (root / "headers").open("w") as headers, (root / "link").open("w") as link:
    for name, (lib, dev) in json.loads((root / "libs").read_text()).items():
        if name.startswith(("nix-main", "nix-cmd")):
            continue
        include(dev)
        print("-L" + lib + "/lib", "-l" + name.replace("-", ""), file=link)
    gc = next(p for p in seen if "-boehm-gc-" in p and p.endswith("-dev"))
    pc = (Path(gc) / "lib/pkgconfig/bdw-gc.pc").read_text()
    print("-L" + pc.split("libdir=")[1].splitlines()[0] + " -lgc -lstdc++", file=link)
PY
mapfile -t headers <"$tmp/headers"
g++ -std=c++23 -Wno-interference-size -fno-access-control "${headers[@]}" -c "$src/nix.cc" -o "$tmp/nix.o"
json=$(cargo build --locked -p bloomery-nix --message-format=json | python3 -c '
import json, sys
for line in sys.stdin:
    x = json.loads(line)
    if x.get("target", {}).get("name") == "serde_json":
        print(next(f for f in x["filenames"] if f.endswith(".rlib")))')
rustc --edition 2024 "$src/main.rs" -L dependency="$(dirname "$json")" --extern serde_json="$json" \
	-C "link-args=$tmp/nix.o $(tr '\n' ' ' <"$tmp/link")" -o "$out"
