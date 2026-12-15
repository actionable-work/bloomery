{lib}: let
  lockFormat = import ./lock-format.nix {inherit lib;};
  fails = value: !(builtins.tryEval (builtins.deepSeq value true)).success;

  lock = {
    version = 5;
    cargo-lock-hash = "0000000000000000000000000000000000000000000000000000000000000000";
    packages = {
      "app-0.1.0" = {
        lib-name = "app";
        dependency-edges = [
          {package = "dep-1.0.0";}
          {
            package = "dep-1.0.0";
            extern-name = "dep_alias";
            kind = "build";
            target = "cfg(unix)";
          }
        ];
        proc-macro = false;
        edition = "2021";
      };
      "dep-1.0.0" = {
        lib-name = "dep_lib";
        features = ["default" "std"];
        proc-macro = false;
        edition = "2021";
        variants = [{features = ["default"];}];
      };
    };
    contexts = {
      "app-0.1.0" = {packages = ["app-0.1.0" "dep-1.0.0"];};
      "other-0.1.0" = {
        packages = ["dep-1.0.0"];
        variants."dep-1.0.0" = 0;
      };
    };
  };
  decoded = lockFormat.decode lock;
in {
  testLockContextWithoutVariantUsesGlobalRecord = {
    expr = decoded.contexts."app-0.1.0"."dep-1.0.0";
    expected = {
      features = ["default" "std"];
      dependencies = [];
      dependency-edges = [];
    };
  };

  testLockContextVariantSelectsPackageVariant = {
    expr = decoded.contexts."other-0.1.0"."dep-1.0.0".features;
    expected = ["default"];
  };

  testLockEdgeWithoutExternNameBindsLibraryName = {
    expr = (builtins.head decoded.packages."app-0.1.0".dependency-edges).extern-name;
    expected = "dep_lib";
  };

  testLockEdgeWithoutKindIsNormal = {
    expr = map (edge: edge.kind) decoded.packages."app-0.1.0".dependency-edges;
    expected = ["normal" "build"];
  };

  testLockDependenciesDeriveFromEdgeProjection = {
    expr = {
      package = decoded.packages."app-0.1.0".dependencies;
      context = decoded.contexts."app-0.1.0"."app-0.1.0".dependencies;
      variants = decoded.packages."dep-1.0.0" ? variants;
    };
    expected = {
      package = ["dep-1.0.0"];
      context = ["dep-1.0.0"];
      variants = false;
    };
  };

  testLockVersionSixPreservesReleaseAndSourceMetadata = {
    expr = let
      result = lockFormat.decode (lib.recursiveUpdate lock {
        version = 6;
        manifest-hashes.app = "digest";
        packages."app-0.1.0".git-subdir = "nested/app";
        packages."dep-1.0.0" = {
          published = "2025-01-01T00:00:00Z";
          yanked = false;
        };
      });
    in {
      inherit (result.packages."dep-1.0.0") published yanked;
      inherit (result.packages."app-0.1.0") git-subdir;
      inherit (result) manifest-hashes;
      contexts = result.contexts == decoded.contexts;
    };
    expected = {
      published = "2025-01-01T00:00:00Z";
      yanked = false;
      git-subdir = "nested/app";
      manifest-hashes.app = "digest";
      contexts = true;
    };
  };

  testLockOlderVersionsFail = {
    expr = builtins.all (version: fails (lockFormat.decode (lock // {inherit version;}))) [3 4];
    expected = true;
  };

  testLockMissingVariantSelectionFails = {
    expr = {
      outOfRange = fails (lockFormat.decode (lib.recursiveUpdate lock {contexts."other-0.1.0".variants."dep-1.0.0" = 1;})).contexts;
      outsidePackages = fails (lockFormat.decode (lib.recursiveUpdate lock {contexts."app-0.1.0".variants."missing-1.0.0" = 0;})).contexts;
      unknownPackage = fails (lockFormat.decode (lib.recursiveUpdate lock {contexts."app-0.1.0".packages = ["missing-1.0.0"];})).contexts;
    };
    expected = {
      outOfRange = true;
      outsidePackages = true;
      unknownPackage = true;
    };
  };
}
