{pkgs}: let
  cli = ../../packages/rust/libs/cli;
in
  pkgs.runCommand "daemon-contracts" {
    passthru.bloomery = ["CLI-DAEMON-DAEMON-001" "CLI-DAEMON-PROTOCOL-012"];
    nativeBuildInputs = [pkgs.python3];
  } ''
    python3 - <<'PY'
    import pathlib, tomllib

    def check(root, allowed):
        root = pathlib.Path(root)
        manifest = tomllib.loads((root / "Cargo.toml").read_text())
        assert set(manifest.get("dependencies", {})) == allowed, root
        assert not manifest.get("build-dependencies"), root
        assert not (root / "build.rs").exists(), root
        for path in (root / "src").rglob("*.rs"):
            source = path.read_text()
            for token in ["/nix/store", "nix-store", "nix-instantiate", "std::process",
                          "Command::new", "bloomery_nix", "fs::write", "File::create", "OpenOptions"]:
                assert token not in source, (path, token)

    check("${cli + "/daemon-protocol"}", {"serde", "serde_json"})
    check("${cli + "/daemon-transport"}", set())
    PY
    touch "$out"
  ''
