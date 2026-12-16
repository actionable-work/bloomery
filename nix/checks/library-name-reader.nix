{
  pkgs,
  lib,
}: let
  cases = [
    {
      text = ''        lib.name = """
        actual_library"""'';
      expected = "actual_library";
    }
    {
      text = ''        lib.name = """actual_\
                 library"""'';
      expected = "actual_library";
    }
    {
      text = ''        [lib]
        name = "actual_library"
      '';
      expected = "actual_library";
    }
    {
      text = ''        [ 'lib' ] # target
        'name' = 'actual_library'
      '';
      expected = "actual_library";
    }
    {
      text = ''lib.name = "actual_library"'';
      expected = "actual_library";
    }
    {
      text = ''lib = { path = "src/custom.rs", name = "actual_library" }'';
      expected = "actual_library";
    }
    {
      text = ''lib.name = "actual_\u006cibrary"'';
      expected = "actual_library";
    }
    {
      text = ''        [package]
        name = "package-name"
        description = """
        [lib]
        name = "not_a_target"
        """
        # [lib]
      '';
      expected = "package_name";
    }
  ];
  targets = import ../../lib/workspace/cargo-targets.nix {inherit lib;};
  builders = import ../../lib/builders {inherit pkgs lib;};
  root = ../../tests/basic-workspace;
  raw = builtins.fromTOML (builtins.readFile (root + "/bloomery.lock"));
  expanded = (import ../../lib/workspace/lock-format.nix {inherit lib;}).decode raw;
  # Legacy records must supply both fields explicitly.
  lock =
    raw
    // {
      version = 6;
      packages = expanded.packages;
      contexts = lib.mapAttrs (_: records: {packages = builtins.attrNames records;}) expanded.contexts;
    };
  externalId = lib.findFirst (lib.hasPrefix "itoa-") null (builtins.attrNames lock.packages);
  evaluatesWithout = fields: let
    workspace = (import ../../lib/mk-workspace.nix {inherit pkgs lib;}) {
      inherit root;
      source.bloomeryLock = (import ../../lib/test-lock.nix {inherit lib;}) (lock
        // {
          packages =
            lock.packages
            // {
              ${externalId} = builtins.removeAttrs lock.packages.${externalId} fields;
            };
        });
    };
  in
    (builtins.tryEval workspace.crates.${externalId}.drvPath).success;
  manifestText = ''
    [package]
    name = "fixture"
    version = "1.0.0"
    build = "custom.rs"
    links = "native"

    [[bin]]
    name = "tool"
    path = "wrong.rs"

    [lib]
    path = "library.rs"

    [dependencies]
    active = { version = "1", optional = true }
    inactive = { version = "1", optional = true }

    [features]
    default = ["one"]
    one = ["two"]
    two = ["three"]
    three = ["four"]
    four = ["dep:active", "active?/forward", "inactive?/forward"]
  '';
  manifest = builtins.fromTOML manifestText;
  metadata = targets.metadata {inherit manifest;};
  resolution = (import ../../lib/workspace/features.nix {inherit lib;}).resolveFeatures {
    root = ./.;
    readToml = name:
      if name == "fixture"
      then manifest
      else {};
    lockPackages = map (name: {
      inherit name;
      version = "1.0.0";
      isWorkspace = name == "fixture";
    }) ["fixture" "active" "inactive"];
  };
  args = {
    pkg = {
      inherit metadata;
      name = "fixture";
      crateName = "fixture";
      version = "1.0.0";
      isWorkspace = true;
    };
    src = pkgs.runCommand "manifest-fixture" {} ''
      mkdir "$out"
      cp ${builtins.toFile "Cargo.toml" manifestText} "$out/Cargo.toml"
      echo 'compile_error!("wrong entry or script");' > "$out/wrong.rs"
      cp "$out/wrong.rs" "$out/build.rs"
      cat > "$out/custom.rs" <<'RS'
      fn main() {
          assert_eq!(env!("CARGO_MANIFEST_LINKS"), "native");
          #[cfg(feature = "default")]
          assert_eq!(std::env::var("CARGO_FEATURE_FOUR").unwrap(), "1");
          println!("cargo:rustc-cfg=custom");
      }
      RS
      cat > "$out/library.rs" <<'RS'
      #[cfg(not(custom))]
      compile_error!("missing custom build script");
      #[cfg(all(verify_features, not(all(feature = "default", feature = "four"))))]
      compile_error!("missing transitive feature");
      #[cfg(any(feature = "active", feature = "inactive", feature = "forward"))]
      compile_error!("dependency feature leaked into local cfg");
      pub fn async() {}
      #[test]
      fn selected_library() { async(); }
      RS
    '';
  };
  crate = builders.buildCrateWith {} (args
    // {
      features = resolution.fixture;
      defaultRustcFlags = ["--cfg" "verify_features"];
    });
  checks = map (builder: builder {} args) [builders.checkCrateWith builders.testCrateWith builders.docCrateWith builders.clippyCrateWith];
in
  assert evaluatesWithout [];
  assert !evaluatesWithout ["lib-path"];
  assert !evaluatesWithout ["edition"];
  assert lib.all (sample: let
    inputs = targets.metadata {manifest = builtins.fromTOML sample.text;};
  in
    (
      if inputs.libName == null
      then "package_name"
      else inputs.libName
    )
    == sample.expected)
  cases;
  assert resolution.fixture == ["default" "one" "two" "three" "four"];
  assert resolution.active == ["default" "forward"] && !(resolution ? inactive);
  assert (targets.metadata {manifest.package.build = false;}).buildPath == null;
    pkgs.runCommand "bloomery-library-name-reader" {
      passthru.bloomery = [
        "NIXLIB-GRAPH-DERIVATIONS-011"
        "NIXLIB-GRAPH-DERIVATIONS-062"
        "NIXLIB-GRAPH-DERIVATIONS-063"
        "NIXLIB-GRAPH-DERIVATIONS-064"
        "NIXLIB-GRAPH-DERIVATIONS-065"
      ];
      builds = [crate] ++ checks;
    } ''
      for build in $builds; do
        test ! -e "$build/skipped"
      done
      mkdir "$out"
    ''
