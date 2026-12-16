"""Compare every named mkFlake output before and after one workspace edit."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib

graph, cli, suite = sys.argv[1:]
root = Path.cwd() / "fixture"
manifest = root / "Cargo.toml"
config = root / ".bloomery/config.toml"
lock = root / "bloomery.lock"
cargo = root / "Cargo.lock"
app = root / "crates/app/Cargo.toml"


def reset():
    if root.exists():
        shutil.rmtree(root)
    shutil.copytree(source / "tests/source-isolation-workspace/fixtures/base", root)
    root.chmod(0o755)
    for path in root.rglob("*"):
        path.chmod(0o755 if path.is_dir() else 0o644)
    (root / "flake.nix").write_text("{}\n")
    if suite != "config_scope":
        append(config, "\n[formatters.taplo]\nenable = false\n[formatters.toml-sort]\nenable = false\n"
                       "[formatters.rustfmt]\nenable = false\n")


def append(path, text):
    with path.open("a") as stream:
        stream.write(text)


def sync():
    subprocess.run([cli, "sync"], cwd=root, check=True)


def evaluate(error=None, attr="identities"):
    result = subprocess.run(
        ["nix-instantiate", graph, "--arg", "source", source, "--arg", "fixture", root,
         "--eval", "--strict", "--json", "--read-write-mode", "-A", attr],
        capture_output=True, text=True,
    )
    if error:
        assert result.returncode and error in result.stderr, result.stderr
        return
    assert result.returncode == 0, result.stderr
    data = json.loads(result.stdout)
    if attr == "recovery":
        return data
    paths = data["checks"]
    for section, prefix in [("compilers", "compile/"), ("scripts", "script/"), ("packages", "pkg/")]:
        paths.update({prefix + k: v for k, v in data[section].items()})
    return paths


def changed(before, expected):
    after = evaluate()
    actual = {key for key in before.keys() | after.keys() if before.get(key) != after.get(key)}
    print("changed", sorted(actual), flush=True)
    assert actual == expected, (actual - expected, expected - actual)
    return after


def freshness():
    error = "app manifest changed since bloomery.lock was generated; run bloomery sync"
    for edit in [
        lambda s: s.replace("2021", "2024"),
        lambda s: s + '\n[features]\ndefault = ["extra"]\nextra = []\n',
        lambda s: s.replace("path =", "default-features = false, path ="),
    ]:
        reset()
        app.write_text(edit(app.read_text()))
        evaluate(error)
        state = evaluate(attr="recovery")
        assert state["shell"].endswith(".drv") and state["guarded"], state
        failed = subprocess.run(["bash", "-ec", state["command"]], text=True, capture_output=True)
        assert failed.returncode and error in failed.stderr, failed
        sync()
        assert not evaluate(attr="recovery")["guarded"]
        evaluate()
    reset()
    text = lock.read_text()
    missing = text[:text.index("[manifest-hashes]")] + text[text.index("[packages."):]
    for version in (4, 5, 6, 7):
        lock.write_text(missing.replace("version = 6", f"version = {version}", 1))
        if version == 4:
            evaluate("Unsupported bloomery.lock version")
            evaluate("expected version 5, 6 or 7. Run 'bloomery sync'")
        else:
            evaluate(error)
    reset()
    link = app.parent / "src/link.rs"
    link.symlink_to("/outside/source.rs")
    evaluate("unsupported symlink")
    append(app, '\n[lib]\npath = "src/lib.rs"\n')
    sync()
    evaluate("unsupported symlink")


def path_dependencies():
    append(manifest, 'exclude = ["excluded"]\n[workspace.dependencies]\n'
                     'unused = { path = "../unused" }\n'
                     'shared = { path = "../shared" }\nexcluded = { path = "excluded" }\n')
    for name, directory in [("shared", root.parent / "shared"), ("excluded", root / "excluded")]:
        (directory / "src").mkdir(parents=True)
        (directory / "src/lib.rs").touch()
        (directory / "Cargo.toml").write_text(f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2021"\n')
        app.write_text(app.read_text().replace("[dependencies]", f"[dependencies]\n{name}.workspace = true"))
    sync()
    hashes = tomllib.loads(lock.read_text())["manifest-hashes"]
    assert {"shared", "excluded"} <= hashes.keys(), hashes
    state = evaluate(attr="recovery")
    assert not state["errors"] and not state["guarded"], state


def config_scope():
    before = evaluate()
    append(config, "\n[checks.slowTests]\nenable = false\n")
    before = changed(before, {"core:treefmt-check"})
    append(root / "flake.nix", "# formatting input\n")
    changed(before, {"core:treefmt-check"})
    append(config, '\n[formatters.taplo]\nenable = false\n[formatters.toml-sort]\nenable = false\n'
                   '\n[checks.licenses]\nenable = true\nallow = ["MIT"]\n')
    before = evaluate()
    config.write_text(config.read_text().replace('"MIT"', '"Apache-2.0"'))
    changed(before, {name + ":licenses" for name in ["app", "dep", "other"]})


def profiles():
    manifest.write_text('[workspace]\nmembers = ["crates/other"]\nresolver = "2"\n')
    (root / "crates/other/src/main.rs").write_text("fn main() {}\n")
    config.write_text('version = 4\n[build]\nlibPackages = true\n[checks]\nenable = true\n'
                      '[checks.crates]\nenable = true\n[checks.packages]\nenable = true\n'
                      '[formatters.taplo]\nenable = false\n[formatters.toml-sort]\nenable = false\n')
    sync()
    before = evaluate()
    append(manifest, "\n[profile.dev]\nopt-level = 1\n")
    before = changed(before, {"other:check", "other:clippy", "other:test", "other:doctest"})
    append(manifest, "\n[profile.release]\nopt-level = 2\n")
    changed(before, {"other:lib", "other:bin", "pkg/other", "pkg/other:lib", "pkg/default"})


def locks():
    before = evaluate()
    append(lock, "# comment\n")
    changed(before, set())
    digest = tomllib.loads(lock.read_text())["cargo-lock-hash"]
    append(cargo, "\n")
    lock.write_text(lock.read_text().replace(digest, hashlib.sha256(cargo.read_bytes()).hexdigest()))
    changed(before, set())
    append(root / "crates/dep/Cargo.toml", "\n")
    changed(before, {"dep:test", "dep:unused-dependencies"})


def manifests():
    dep = root / "crates/dep/Cargo.toml"
    before = evaluate()
    for edit in [
        '\n[dev-dependencies]\n',
        '\n[target.unknown.dev-dependencies]\nother = { path = "../other" }\n',
        '\n[[test]]\nname="extra"\npath="src/lib.rs"\n',
        '\n[[bench]]\nname="speed"\npath="src/lib.rs"\n',
        '\n[[example]]\nname="demo"\npath="src/lib.rs"\n',
    ]:
        reset()
        append(dep, edit)
        sync()
        policy = {"workspace:dependencies", "workspace:default-features"} if "target.unknown" in edit else set()
        changed(before, {"dep:test", "dep:unused-dependencies"} | policy)
    # Active dev edges also feed rustdoc examples and workspace policy checks.
    reset()
    append(root / "crates/other/Cargo.toml", '\n[dev-dependencies]\ndep = { path = "../dep" }\n')
    sync()
    changed(before, {"other:test", "other:unused-dependencies", "other:doctest",
                     "workspace:dependencies", "workspace:default-features"})
    for edit in ['description = "new"\n', '[features]\ndefault = ["fast"]\nfast = []\n']:
        reset()
        append(dep, "\n" + edit)
        sync()
        changed(before, {k for k in before if k.startswith(("app:", "dep:", "pkg/app", "pkg/dep"))}
                | {"pkg/default"})


def binaries():
    # A script can read any selected file, including main.rs.
    (app.parent / "build.rs").unlink()
    sync()
    before = evaluate()
    append(app.parent / "src/main.rs", "// edit\n")
    before = changed(before, {"app:bin", "app:test", "app:unused-dependencies", "pkg/app", "pkg/default"})
    append(app.parent / "src/lib.rs", "// edit\n")
    changed(before, {k for k in before if k.startswith(("app:", "pkg/app"))} | {"pkg/default"})
    dep = root / "crates/dep"
    for path in ["src/bin/helper.rs", "tools/main.rs", "src/shared.rs"]:
        entry = dep / path
        entry.parent.mkdir(exist_ok=True)
        entry.write_text("fn main() {}\n")
        append(dep / "Cargo.toml", f'\n[[bin]]\nname="{entry.parent.name}"\npath="{path}"\n')
        sync()
        before = evaluate()
        append(entry, "// edit\n")
        after = evaluate()
        for key in ["dep:lib", "dep:doc", "dep:doctest", "app:lib", "pkg/app"]:
            assert (after[key] != before[key]) == (path == "src/shared.rs"), (path, key)
        assert after["pkg/" + entry.parent.name] != before["pkg/" + entry.parent.name]


def members():
    before = evaluate()
    extra = root / "crates/extra"
    shutil.copytree(root / "crates/other", extra)
    (extra / "Cargo.toml").write_text((extra / "Cargo.toml").read_text().replace("other", "extra"))
    manifest.write_text(manifest.read_text().replace('"crates/app"', '"crates/extra", "crates/app"'))
    sync()
    after = evaluate()
    assert after.keys() > before.keys()
    assert all(after[k] == v for k, v in before.items())
    assert all(k.startswith(("extra:", "pkg/extra")) for k in after.keys() - before.keys())
    reset()
    shutil.move(root / "crates/other", root / "tests/other")
    manifest.write_text('[package]\nname="outer"\nversion="0.1.0"\nedition="2021"\n'
                        '[workspace]\nmembers=["tests/other"]\nresolver="2"\n')
    (root / "src").mkdir()
    (root / "src/lib.rs").write_text("pub fn outer() {}\n")
    sync()
    before = evaluate()
    append(root / "tests/other/src/lib.rs", "\n")
    changed(before, {k for k in before if k.startswith(("other:", "pkg/other"))})


def targets():
    before = evaluate()
    for directory in ("examples", "benches"):
        target = app.parent / directory / "smoke.rs"
        target.parent.mkdir()
        target.write_text("fn main() {}\n")
        before = changed(before, {"app:unused-dependencies"})
        append(target, "// edited\n")
        before = changed(before, {"app:unused-dependencies"})
    for path in ["build.rs", "src/lib.rs"]:
        append(app.parent / path, "// edited\n")
        before = changed(before, {k for k in before if k.startswith(("app:", "pkg/app"))}
                         | {"pkg/default", "script/app"} | ({"compile/app"} if path == "build.rs" else set()))
    append(app, '\n[build-dependencies]\nother = { path = "../other" }\n')
    sync()
    before = evaluate()
    append(root / "crates/other/src/lib.rs", "// edited\n")
    changed(before, {k for k in before if k.startswith(("app:", "pkg/app", "other:", "pkg/other"))}
            | {"pkg/default", "script/app", "compile/app"})


def registry():
    # Supply two offline versions through Cargo directory source replacement.
    # Only the lock selection changes between evaluations.
    (root / ".cargo").mkdir()
    (root / ".cargo/config.toml").write_text(
        '[source.crates-io]\nreplace-with="local"\n[source.local]\ndirectory="vendor"\n')
    append(root / "crates/other/Cargo.toml", '\n[dependencies]\nitoa = "1"\n')
    # Directory replacement bypasses Cargo's sparse cache. Supply the release
    # records sync reads offline alongside the vendored packages.
    index = Path.home() / ".cargo/registry/index/index.crates.io-1949cf8c6b5b557f/.cache/it/oa/itoa"
    index.parent.mkdir(parents=True, exist_ok=True)
    versions = ("1.0.9", "1.0.10")
    index.write_bytes(b"\0".join(json.dumps({
        "vers": version, "pubtime": "2023-12-09T01:26:26Z", "yanked": False,
    }).encode() for version in versions))
    for version in versions:
        vendor = root / "vendor" / ("itoa-" + version)
        (vendor / "src").mkdir(parents=True)
        (vendor / "src/lib.rs").touch()
        (vendor / "Cargo.toml").write_text(f'[package]\nname="itoa"\nversion="{version}"\nedition="2021"\n')
        checksum = hashlib.sha256(version.encode()).hexdigest()
        (vendor / ".cargo-checksum.json").write_text(json.dumps({"files": {}, "package": checksum}))
        if version == "1.0.9":
            sync()
            before = evaluate()
    subprocess.run(["cargo", "update", "--offline", "-p", "itoa"], cwd=root, check=True)
    sync()
    changed(before, {k for k in before if k.startswith(("other:", "pkg/other"))})


source = Path(sys.argv[0]).resolve().parents[2]
reset()
suites = {fn.__name__: fn for fn in (freshness, path_dependencies, profiles, config_scope, locks, members, targets, manifests, binaries, registry)}
suites[suite]()
