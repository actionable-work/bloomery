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
  # Use the same bytes that Rust checks against its canonical encoder.
  rust = builtins.readFile ../../packages/rust/libs/cli/lockfile/src/lib.rs;
  roundTrip = lib.last (lib.splitString ''const V7_FIXTURE: &str = r#"'' rust);
  fixture = builtins.fromTOML (builtins.head (lib.splitString ''"#;'' roundTrip));
  compact = lockFormat.decode fixture;
in {
  testV7LibraryDefaults = {
    expr = {
      app = compact.packages."app-1.0.0" ? lib-name;
      appPath = compact.packages."app-1.0.0" ? lib-path;
      leafPath = compact.packages."leaf-1.0.0" ? lib-path;
      inherit (compact.packages."dep-lib-1.0.0") lib-name lib-path edition proc-macro yanked;
    };
    expected = {
      app = false;
      appPath = false;
      leafPath = false;
      lib-name = "dep_lib";
      lib-path = "src/lib.rs";
      edition = "2021";
      proc-macro = false;
      yanked = false;
    };
  };

  testV7SelectedClosures = {
    expr = compact.contexts;
    expected = lib.genAttrs ["app-1.0.0" "other-1.0.0"] (member: {
      ${member} = {
        features = [];
        dependencies = ["dep-lib-1.0.0"];
        dependency-edges = [
          {
            package = "dep-lib-1.0.0";
            extern-name = "dep_lib";
            kind = "normal";
          }
        ];
      };
      "dep-lib-1.0.0" = {
        features = [];
        dependencies = ["leaf-1.0.0"];
        dependency-edges = [
          {
            package = "leaf-1.0.0";
            extern-name = "leaf";
            kind = "normal";
          }
        ];
      };
      "leaf-1.0.0" = {
        features = ["small"];
        dependencies = [];
        dependency-edges = [];
      };
    });
  };

  testLegacyRejectsShorthands = {
    expr = builtins.all (
      version: let
        reject = patch: fails (lockFormat.decode (lib.recursiveUpdate (lock // {inherit version;}) patch));
      in
        reject {packages."app-0.1.0".lib-name = "";}
        && reject {packages."app-0.1.0".lib-path = "";}
        && reject {packages."app-0.1.0".dependency-edges = ["dep-1.0.0"];}
        && reject {contexts."app-0.1.0".selections = "other-0.1.0";}
        && fails (lockFormat.decode {
          inherit version;
          packages.demo.edition = "2021";
        })
        && fails (lockFormat.decode {
          inherit version;
          contexts.demo = {};
        })
    ) [5 6];
    expected = true;
  };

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

  testLockContextValidation = {
    expr = let
      bindings = import ./dependency-bindings.nix {inherit lib;};
      reject = context:
        fails (bindings.validate (decoded // {contexts.member = context;}));
      complete = decoded.contexts."app-0.1.0";
      app = complete."app-0.1.0";
      altered = changes: complete // {"app-0.1.0" = app // changes;};
      edge = builtins.head app.dependency-edges;
      variant = altered {
        dependency-edges = [(edge // {extern-name = "alias";})];
      };
      omit = context: builtins.removeAttrs context ["dep-1.0.0"];
    in {
      shared = reject complete;
      changed = reject variant;
      missingShared = reject (omit complete);
      missingVariant = reject (omit variant);
      missingOwner = reject (complete // {unknown = app;});
      badProjection = reject (altered {dependencies = [];});
      badKind = reject (altered {dependency-edges = [(edge // {kind = "other";})];});
      missingEdges = reject (complete // {"app-0.1.0" = builtins.removeAttrs app ["dependency-edges"];});
    };
    expected = {
      shared = false;
      changed = false;
      missingShared = true;
      missingVariant = true;
      missingOwner = true;
      badProjection = true;
      badKind = true;
      missingEdges = true;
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
