{pkgs}: let
  inherit (pkgs.stdenv.hostPlatform) system;
  # `tryEval` cannot read a diagnostic, so each message case evaluates mkFlake
  # in a nested evaluator and matches its stderr. Stub package sets keep the
  # cases independent of workspace builds.
  # These errors are forced before any workspace is constructed.
  loader = pkgs.lib.fileset.toSource {
    root = ./.;
    fileset = pkgs.lib.fileset.unions [./mk-flake.nix ./build-config.nix];
  };
  fixture = pkgs.lib.fileset.toSource {
    root = ../tests/basic-workspace;
    fileset = ../tests/basic-workspace/.bloomery/config.toml;
  };
  upgradeFixture = version:
    pkgs.writeTextFile {
      name = "bloomery-format-${version}";
      destination = "/.bloomery/config.toml";
      text = "version = ${version}";
    };
  diagnostics = pkgs.writeText "billet-diagnostics.nix" ''
    let
      lib = import ${pkgs.path}/lib;
      mkFlake = import ${loader}/mk-flake.nix {};
      flake = billets:
        mkFlake {
          nixpkgs = {
            inherit lib;
            legacyPackages."${system}" = {};
          };
          systems = ["${system}"];
          root = ${fixture};
          inherit billets;
        };
      consumer = root: import ${loader}/mk-flake.nix {
        bloomeryCli = _: "cli";
        bloomeryLib = _: {mkWorkspace = args: builtins.seq args {};};
      } {
        nixpkgs = {
          inherit lib;
          legacyPackages."${system}".mkShell = args: args.packages;
        };
        systems = ["${system}"];
        inherit root;
      };
      older = map consumer [${upgradeFixture "1"} ${upgradeFixture "2"} ${upgradeFixture "3"}];
    in {
      upgrade = builtins.all (outputs: outputs.devShells."${system}".default == ["cli"]) older;
      legacyPackages = (builtins.elemAt older 2).packages."${system}";
      malformed = (flake (_: [])).billets."${system}";
      missingCheck = (flake (_: {service = {};})).billets."${system}".service;
      badCheck = (flake (_: {service.validationCheck = "check";})).billets."${system}".service;
    }
  '';
in
  pkgs.runCommand "bloomery-billet-diagnostics" {
    nativeBuildInputs = [pkgs.nix];
    passthru.bloomery = [
      "NIXLIB-FLAKE-BILLETS-005"
      "NIXLIB-FLAKE-BILLETS-006"
      "NIXLIB-FLAKE-BILLETS-012"
      "NIXLIB-FLAKE-CONFIGURATION-032"
    ];
  } ''
    export HOME="$TMPDIR" NIX_STATE_DIR="$TMPDIR/state"
    expect_error() {
      if nix-instantiate --eval --store dummy:// ${diagnostics} -A "$1" 2> "$TMPDIR/$1.err"; then
        echo "$1 evaluated, expected an error" >&2
        exit 1
      fi
      if ! grep -qF -- "$2" "$TMPDIR/$1.err"; then
        echo "$1 diagnostic lacks '$2':" >&2
        cat "$TMPDIR/$1.err" >&2
        exit 1
      fi
    }
    test "$(nix-instantiate --eval --store dummy:// ${diagnostics} -A upgrade)" = true
    expect_error legacyPackages 'must be migrated with bloomery config upgrade'
    expect_error malformed 'bloomery: billets callback for ${system} must return'
    expect_error missingCheck 'bloomery: billets.${system}.service.validationCheck'
    expect_error badCheck 'bloomery: billets.${system}.service.validationCheck'
    touch "$out"
  ''
