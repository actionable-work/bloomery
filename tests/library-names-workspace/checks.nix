{nixpkgs}: {
  eachSystem,
  perSystemWorkspace,
}: {
  checks = eachSystem (system: let
    pkgs = nixpkgs.legacyPackages.${system};
    lib = pkgs.lib;
    workspace = perSystemWorkspace.${system};
    unified = (import ../../lib/mk-workspace.nix {inherit pkgs lib;}) {
      root = ./.;
      build.unify = true;
      checks.enable = true;
      checks.crateCheck = true;
      checks.includePackageChecks = true;
    };
    fallback = (import ../../lib/mk-workspace.nix {inherit pkgs lib;}) {
      root = ./.;
      source.bloomeryLock = null;
      features.cratesIoIndex = ../crates-index;
      build.unify = false;
      checks.enable = true;
      checks.crateCheck = true;
      checks.includePackageChecks = true;
    };
    fetched = overrides: kind: source: bloomeryLock: let
      fixturePkgs = pkgs // {fetchurl = _: source;};
    in
      (import ../../lib/mk-workspace.nix {
        pkgs = fixturePkgs;
        inherit lib;
        gitFetch = _: {
          outPath = builtins.path {
            path = source;
            name = "checkout";
          };
        };
      }) {
        inherit overrides;
        root = ./fixtures/fetched;
        source.bloomeryLock = bloomeryLock;
        source.cargoLock = builtins.toFile "fetched-${kind}-Cargo.lock" ''
          version = 4
          [[package]]
          name = "fetched-consumer"
          version = "0.1.0"
          dependencies = ["different-name"]
          [[package]]
          name = "different-name"
          version = "0.1.0"
          source = "${
            if kind == "registry"
            then "registry+https://github.com/rust-lang/crates.io-index"
            else "git+https://example.invalid/crates?rev=0123456789abcdef0123456789abcdef01234567#0123456789abcdef0123456789abcdef01234567"
          }"
          checksum = "0000000000000000000000000000000000000000000000000000000000000000"
        '';
        features.cratesIoIndex = ../crates-index;
        checks.enable = true;
        checks.crateCheck = true;
      };
    fetchedLock = subdir:
      (import ../../lib/test-lock.nix {inherit lib;}) {
        version = 5;
        manifest-hashes.fetched-consumer = import ../../lib/workspace/manifest-hash.nix {} (builtins.fromTOML (builtins.readFile ./fixtures/fetched/Cargo.toml));
        packages."fetched-consumer-0.1.0" = {
          lib-name = "fetched_consumer";
          edition = "2021";
          proc-macro = false;
          dependency-edges = [{package = "different-name-0.1.0";}];
        };
        packages."different-name-0.1.0" =
          lib.optionalAttrs (subdir != null) {git-subdir = subdir;}
          // lib.optionalAttrs (subdir == "crates/x") {build-script = "build.rs";}
          // {
            lib-name = "actual_library";
            lib-path = "src/lib.rs";
            edition = "2021";
            proc-macro = false;
          };
      };
    fetchedChecks = lib.concatMap (kind: let
      fetch = fetched {} kind ./crates/different-name;
      unlocked = fetch null;
      fixture = fetch (fetchedLock (
        if kind == "git"
        then "."
        else null
      ));
    in
      assert !(builtins.tryEval unlocked.crates."different-name-0.1.0".drvPath).success; [
        fixture.crates."fetched-consumer-0.1.0"
        fixture.checks."fetched-consumer:clippy"
      ]) ["registry" "git"];
    variants = builtins.attrValues unified.checks;
    # Index resolution intentionally has no Bloomery lock; generated-lock
    # validation is exercised by the normal workspace check set above.
    fallbackChecks = builtins.attrValues (builtins.removeAttrs fallback.checks ["workspace:lock"]);
    checked = builtins.attrValues workspace.checks;
    dep = workspace.crates."different-name-0.1.0";
    macro = workspace.crates."different-macros-0.1.0";
    builders = import ../../lib/builders {inherit pkgs lib;};
    source = name: version: code:
      pkgs.linkFarm "${name}-${version}-source" [
        {
          name = "Cargo.toml";
          path = builtins.toFile "Cargo.toml" ''
            [package]
            name = "${name}"
            version = "${version}"
            edition = "2021"
            [lib]
            name = "actual_library"
          '';
        }
        {
          name = "src/lib.rs";
          path = builtins.toFile "lib.rs" code;
        }
      ];
    version = isWorkspace: number:
      (builders.buildCrateWith {defaultLinker = null;}) {
        pkg = {
          name = "different-name";
          version = number;
          id = "different-name-${number}";
          crateName = "actual_library";
          libName = "actual_library";
          inherit isWorkspace;
        };
        src = source "different-name" number ''pub fn version() -> &'static str { env!("CARGO_PKG_VERSION") }'';
      };
    first = version false "1.0.0";
    second = version false "2.0.0";
    uncompressed = pkgs.runCommand "naming-uncompressed-library" {nativeBuildInputs = [pkgs.zstd];} ''
      mkdir -p "$out/lib"
      tar --zstd -xf ${first}/meta.tar.zst -C "$out/lib"
      tar --zstd -xf ${first}/lib.tar.zst -C "$out/lib"
    '';
    aliasTest = (builders.testCrateWith {defaultLinker = null;}) {
      pkg = {
        name = "alias-check";
        version = "0.1.0";
        crateName = "alias_check";
        libName = "alias_check";
      };
      src = pkgs.writeTextDir "src/lib.rs" ''
        #[test]
        fn aliases_select_exact_versions_and_shared_artifacts() {
            assert_eq!(old_version::version(), "1.0.0");
            assert_eq!(new_version::version(), "2.0.0");
            assert_eq!(first_alias::version(), "1.0.0");
            assert_eq!(second_alias::version(), "1.0.0");
        }
      '';
      dependencies = [first second uncompressed];
      dependencyBindings = [
        {
          dependency = first;
          externName = "old_version";
        }
        {
          dependency = second;
          externName = "new_version";
        }
        {
          dependency = uncompressed;
          externName = "first_alias";
        }
        {
          dependency = uncompressed;
          externName = "second_alias";
        }
      ];
    };
  in {
    validate-library-names =
      assert builtins.length workspace.contextCrates."consumer-package-0.1.0"."different-name-0.1.0".dependencies == 1;
      assert workspace.contextCrates."renamed-consumer-0.1.0"."different-name-0.1.0".dependencies == [];
        pkgs.runCommand "validate-library-names" {
          nativeBuildInputs = [pkgs.zstd];
          passthru.bloomery = [
            "NIXLIB-GRAPH-NAMING-001"
            "NIXLIB-GRAPH-NAMING-002"
            "NIXLIB-GRAPH-NAMING-003"
            "NIXLIB-GRAPH-NAMING-004"
            "NIXLIB-GRAPH-NAMING-005"
            "NIXLIB-GRAPH-NAMING-006"
            "NIXLIB-GRAPH-NAMING-007"
            "NIXLIB-GRAPH-NAMING-008"
            "NIXLIB-GRAPH-NAMING-009"
            "NIXLIB-GRAPH-NAMING-010"
            "NIXLIB-GRAPH-NAMING-011"
            "NIXLIB-GRAPH-NAMING-012"
            "NIXLIB-GRAPH-NAMING-013"
            "NIXLIB-GRAPH-NAMING-014"
            "NIXLIB-GRAPH-NAMING-017"
            "NIXLIB-GRAPH-NAMING-020"
          ];
        } ''
          ${lib.concatMapStringsSep "\n" (check: "test -e ${check}") (checked ++ variants)}
          test "$(${workspace.packages.named-binary}/bin/named-binary)" = 42
          grep -q '"crate":"actual_library"' ${dep}/nix-support/meta.json
          grep -q '"package":"different-name"' ${dep}/nix-support/meta.json
          tar --zstd -tf ${dep}/lib.tar.zst | grep -E 'libactual_library.*\.rlib$'
          tar --zstd -tf ${macro}/meta.tar.zst | grep -E 'libactual_macro.*\.(so|dylib)$'
          tar --zstd -tf ${dep}/meta.tar.zst | grep -E 'libactual_library.*\.rmeta$'
          mkdir "$out"
        '';
    validate-git-sources = import ./git-sources.nix {inherit pkgs lib fetched fetchedLock;};
    validate-library-inputs = import ./library-inputs.nix {inherit pkgs first source version;};
    validate-index-fallback =
      pkgs.runCommand "validate-index-fallback" {
        passthru.bloomery = ["NIXLIB-GRAPH-NAMING-024"];
      } ''
        ${lib.concatMapStringsSep "\n" (check: "test -e ${check}") (fallbackChecks ++ fetchedChecks)}
        mkdir "$out"
      '';
    validate-version-aliases =
      pkgs.runCommand "validate-version-aliases" {
        passthru.bloomery = ["NIXLIB-GRAPH-NAMING-015" "NIXLIB-GRAPH-NAMING-016" "NIXLIB-GRAPH-NAMING-027"];
      } ''
        test -e ${aliasTest}
        mkdir "$out"
      '';
  });
}
