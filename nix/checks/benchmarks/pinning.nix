# Builders, nixpkgs, toolchains, and generators come from pinned revisions.
{context}: let
  inherit (context) lib read lockFor has flakeFor builders codegenBuilders;
  lockPinned = name: let
    nodes = (builtins.fromJSON (read (lockFor name))).nodes;
    inputs = builtins.removeAttrs nodes ["root"];
  in
    lib.all (node: node.locked.type == "path" || node.locked ? rev) (builtins.attrValues inputs);
in
  context.contract {
    name = "pinning";
    passthru.bloomery = [
      "REPOSITORY-BENCHMARKS-ALTERNATIVES-006"
      "REPOSITORY-BENCHMARKS-ALTERNATIVES-007"
      "REPOSITORY-BENCHMARKS-ALTERNATIVES-008"
      "REPOSITORY-BENCHMARKS-HARNESS-032"
      "REPOSITORY-BENCHMARKS-HARNESS-035"
    ];
    assertions = [
      {
        name = "every builder lock pins its inputs to exact revisions";
        ok = lib.all lockPinned builders;
      }
      {
        name = "the rust-overlay toolchain follows the nixpkgs rustc version";
        ok = has (flakeFor "cargo2nix") "rust-bin.stable.\${pkgs.rustc.version}";
      }
      {
        name = "code generators run from pinned builder inputs";
        ok = lib.all (name: has (flakeFor name) "apps.\${system}.generate") codegenBuilders;
      }
    ];
    # Commands override nixpkgs with the measured revision, generators run from the
    # builder subflake, and the toolchain version comes from the measured nixpkgs.
    tests = ["NixInputsTest" "RegenerateTest" "RustVersionTest"];
  }
