In large monorepos, keeping package overrides centralized in a top-level Nix file leads to clutter. Bloomery supports colocated `overrides.nix` files placed directly next to any crate's `Cargo.toml`.

---

## Anatomy of an `overrides.nix`

An `overrides.nix` file can be an attribute set or a function taking `{ pkgs, lib, ... }`:

```nix
# packages/my-app/overrides.nix
{ pkgs, lib, ... }: {
  # Granular source filtering with lib.fileset
  fileset = lib.fileset.unions [
    ./src
    ./assets
    ./Cargo.toml
  ];

  # Custom compilation and documentation flags
  rustcFlags = [ "-Ctarget-cpu=native" ];
  rustdocFlags = [ "--html-in-header" "./header.html" ];

  # Native C system dependencies
  nativeBuildInputs = [ pkgs.pkg-config ];
  buildInputs = [ pkgs.openssl pkgs.zlib ];

  # Integration binaries run concurrently by default. Serialize shared state.
  test.parallelIntegrationTests = false;
  test.timeoutSeconds = 900; # positive seconds per unit or integration binary

  # Native framework asset aggregation
  assets = [ ./data.json ];
  assetDirs = [ "templates" "styles" ];

  # Environment variables for build & runtime
  env = {
    APP_ASSETS_DIR = "./assets";
  };

  # Override active features for this crate
  features = [ "default" "extra-feature" ];

  # Per-crate binary profile overrides
  profile = {
    optLevel = 3;
    lto = "thin";
  };
}
```

---

## Native Framework Asset Pipeline

Bloomery automatically detects and forwards static assets for Rust web, GUI, and game engines (such as Topcoat, Dioxus, Bevy, and Leptos):

- **Default Directories**: Standard directories named `assets/`, `static/`, and `public/` in library or binary crates are automatically discovered and installed under their own names in `$out/bin/` and `$out/share/<bin>/`.
- **Custom Asset Directories (`assetDirs`)**: Declare custom directory names to collect from the crate source (e.g. `assetDirs = [ "templates" "fonts" ];`).
- **Explicit Assets (`assets`)**: Provide explicit path expressions or derivations to bundle (e.g. `assets = [ ./config.toml pkgs.my-data ];`).
- **Downstream Aggregation**: Libraries propagate their assets transitively; the final binary derivation merges upstream library assets with its own crate assets.

Dependencies merge in sorted output-path order. Identical files share a
destination. Conflicting contents or types fail the build before overrides.
Rename one source and update its references. Workspace files fill gaps,
binary-local files override them and explicit assets win in declaration order.

---

## Override Precedence & Merging

Overrides are merged automatically with the following precedence:

1. **Default built-in sys-crate overrides** (e.g. `openssl-sys`, `sqlite3-sys`, `libpq-sys`, `zstd-sys`, `libgit2-sys`, `libssh2-sys`, `bzip2-sys`, `lz4-sys`, `ring`, `curl-sys`, `libudev-sys`, `prost-build`).
2. **Colocated `overrides.nix`** files discovered next to member `Cargo.toml` files.
3. **Flake-level explicit `overrides`** passed to `mkFlake`.

> [!TIP]
> Both hyphenated (`openssl-sys`) and underscored (`openssl_sys`) override identifiers are recognized and normalized automatically.
