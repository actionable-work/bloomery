{
  pkgs,
  lib,
}: let
  builders = import ../../lib/builders {inherit pkgs lib;};
  pkg = {
    name = "consumer";
    crateName = "consumer";
    version = "1.2.3";
    isWorkspace = true;
  };
  sourceFor = package: name: script: body:
    pkgs.runCommand name {} ''
      mkdir -p "$out/src"
      printf '[package]\nname = "${package}"\nversion = "1.2.3"\n' > "$out/Cargo.toml"
      cat > "$out/build.rs" <<'RS'
      fn main() {
        ${script}
      }
      RS
      cat > "$out/src/lib.rs" <<'RS'
      ${body}
      RS
      cp "$out/src/lib.rs" "$out/src/main.rs"
      echo 'fn main() {}' >> "$out/src/main.rs"
    '';
  source = sourceFor pkg.name;
  provider = (builders.buildCrateWith {}) {
    pkg =
      pkg
      // {
        name = "provider";
        crateName = "provider";
        metadata = (import ../../lib/workspace/cargo-targets.nix {inherit lib;}).metadata {
          manifest.package.links = "native-lib";
        };
      };
    src = sourceFor "provider" "links-provider" ''
      println!(r#"cargo::metadata=some-key=literal "$HOME" $(false)=ok"#);
      println!("cargo:old-key=legacy");
    '' "";
  };
  arguments = {
    inherit pkg;
    edition = "2021";
    features = ["fast-path"];
    dependencies = [provider];
    buildScriptDependencies = [];
    defaultRustcFlags = ["-Copt-level=1" "-Cdebuginfo=1"];
    src =
      source "script-consumer" ''
        use std::env::var;
        assert_eq!(var("DEP_NATIVE_LIB_SOME_KEY").unwrap(), r#"literal "$HOME" $(false)=ok"#);
        assert_eq!(var("DEP_NATIVE_LIB_OLD_KEY").unwrap(), "legacy");
        assert_eq!(var("OPT_LEVEL").unwrap(), "1");
        assert_eq!(var("DEBUG").unwrap(), "true");
        assert_eq!(var("CARGO_FEATURE_FAST_PATH").unwrap(), "1");
        assert_eq!(var("CARGO_PKG_VERSION_PATCH").unwrap(), "3");
        assert_eq!(var("TARGET").unwrap(), var("HOST").unwrap());
        assert!(var("CARGO_CFG_TARGET_HAS_ATOMIC").unwrap().contains(','));
        assert!(cfg!(feature = "fast-path"));
        std::fs::write(format!("{}/generated", var("OUT_DIR").unwrap()), "42").unwrap();
        println!("cargo::rustc-check-cfg=cfg(configured)");
        println!("cargo:rustc-cfg=configured");
        println!(r#"cargo::rustc-env=VALUE=literal "$HOME" $(false)=ok"#);
        println!("cargo:rustc-link-arg-bin=unrelated=--invalid-for-this-bin");
        println!("cargo::rustc-link-arg-examples=--examples-only");
        println!("cargo::rustc-cdylib-link-arg=--cdylib-only");
        println!("cargo::rerun-if-env-changed=IGNORED");
      '' ''
        #![deny(unexpected_cfgs)]
        #[cfg(not(configured))]
        compile_error!("missing build script cfg");
        pub const VALUE: &str = env!("VALUE");
        pub const GENERATED: &str = include_str!(concat!(env!("OUT_DIR"), "/generated"));
        #[test]
        fn literal() {
            assert_eq!(VALUE, r#"literal "$HOME" $(false)=ok"#);
            assert_eq!(GENERATED, "42");
        }
      '';
  };
  consumers = args: {
    crate = (builders.buildCrateWith {}) args;
    bin = (builders.buildBinWith {}) (args // {binName = "consumer";});
    check = (builders.checkCrateWith {}) args;
    clippy = (builders.clippyCrateWith {}) args;
    doc = (builders.docCrateWith {}) args;
    doctest = (builders.doctestCrateWith {}) args;
    test = (builders.testCrateWith {}) args;
  };
  builds = consumers arguments;
in {
  "core:build-script-results" =
    assert builds.crate.buildScript == builds.bin.buildScript;
    assert builds.check.buildScript != builds.crate.buildScript;
    assert lib.all (drv: drv.buildScript == builds.check.buildScript) [builds.doc builds.doctest builds.test builds.clippy];
      pkgs.runCommand "build-script-results" {
        passthru.bloomery = [
          "NIXLIB-GRAPH-SCRIPTS-001"
          "NIXLIB-GRAPH-SCRIPTS-003"
          "NIXLIB-GRAPH-SCRIPTS-004"
          "NIXLIB-GRAPH-SCRIPTS-005"
          "NIXLIB-GRAPH-SCRIPTS-006"
        ];
        inputs = lib.attrValues builds;
      } ''
        test "${builds.check.buildScript.PROFILE}" = debug
        test "${builds.crate.buildScript.PROFILE}" = release
        grep -q 'bin:unrelated' ${builds.bin.buildScript}/result.json
        mkdir "$out"
      '';
  "core:build-script-failures" = import ./build-script-failures.nix {inherit pkgs lib arguments consumers builders source;};
}
