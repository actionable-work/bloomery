"""Expand the simple fixture using synthetic registry metadata, without fetching."""

import hashlib
import json
import tomllib


def digest(data):
    return hashlib.sha256(data).hexdigest()


def replace(path, before, after):
    text = path.read_text()
    assert before in text
    path.write_text(text.replace(before, after, 1))


def generate(root):
    # 48 libraries each own a disjoint slice of 400 registry dependencies.
    members = [f"member{i}" for i in range(48)]
    manifest = root / "Cargo.toml"
    replace(
        manifest,
        "members = [",
        "members = [" + "".join(f'"crates/{m}", ' for m in members),
    )
    app = root / "crates/app/Cargo.toml"
    replace(
        app,
        "[dependencies]",
        "[dependencies]\n" + "".join(f'{m} = {{ path = "../{m}" }}\n' for m in members),
    )
    cargo = root / "Cargo.lock"
    lock = root / "bloomery.lock"
    replace(
        cargo,
        "dependencies = [",
        "dependencies = [\n" + "".join(f' "{m}",\n' for m in members),
    )
    replace(
        lock,
        "dependency-edges = [",
        "dependency-edges = ["
        + "".join(f'{{ package = "{m}-0.1.0" }}, ' for m in members),
    )
    reachable = []
    with cargo.open("a") as packages, lock.open("a") as metadata:
        for i, member in enumerate(members):
            deps = [f"stub{j}" for j in range(i, 400, len(members))]
            crate = root / "crates" / member
            (crate / "src").mkdir(parents=True)
            (crate / "src/lib.rs").write_text("pub fn value() -> usize { 1 }\n")
            (crate / "Cargo.toml").write_text(
                f'[package]\nname = "{member}"\nversion = "0.1.0"\nedition = "2021"\n[dependencies]\n'
                + "".join(f'{d} = "=0.1.0"\n' for d in deps)
            )
            ids = [f"{name}-0.1.0" for name in [member, *deps]]
            reachable.extend(ids)
            print(
                f'\n[contexts."{ids[0]}"]\npackages = {json.dumps(ids)}', file=metadata
            )
            for name in [member, *deps]:
                print(
                    f'\n[[package]]\nname = "{name}"\nversion = "0.1.0"', file=packages
                )
                print(
                    f'\n[packages."{name}-0.1.0"]\nlib-name = "{name}"\nproc-macro = false\nedition = "2021"',
                    file=metadata,
                )
                if name == member:
                    print(f"dependencies = {json.dumps(deps)}", file=packages)
                    edges = ", ".join(f'{{ package = "{d}-0.1.0" }}' for d in deps)
                    print(f"dependency-edges = [{edges}]", file=metadata)
                else:
                    print(
                        'source = "registry+https://github.com/rust-lang/crates.io-index"',
                        file=packages,
                    )
                    print(f'checksum = "{digest(name.encode())}"', file=packages)
                    print('lib-path = "src/lib.rs"', file=metadata)
    replace(
        lock,
        "packages = [",
        "packages = [" + "".join(f'"{key}", ' for key in reachable),
    )
    data = tomllib.loads(lock.read_text())
    replace(lock, data["cargo-lock-hash"], digest(cargo.read_bytes()))
    hashes = {}
    for name in ["app", *members]:
        obj = tomllib.loads((root / "crates" / name / "Cargo.toml").read_text())
        hashes[name] = digest(
            json.dumps(obj, sort_keys=True, separators=(",", ":")).encode()
        )
    replace(lock, data["manifest-hashes"]["app"], hashes.pop("app"))
    replace(
        lock,
        "[manifest-hashes]",
        "[manifest-hashes]\n" + "".join(f'{m} = "{h}"\n' for m, h in hashes.items()),
    )
