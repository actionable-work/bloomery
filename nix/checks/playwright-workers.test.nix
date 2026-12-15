{
  pkgs,
  workspace,
}: let
  suite = name: options:
    workspace.playwrightTest ({
        inherit name;
        serverCommand = "${pkgs.nodejs}/bin/node ${../../tests/playwright-runner/server.cjs}";
      }
      // options);
  # Control the build budget independently of the machine running the check.
  files = name: cores: expected: options:
    (suite name ({src = ../../tests/playwright-runner/rendezvous-files;} // options)).overrideAttrs (old: {
      buildCommand = ''
        export NIX_BUILD_CORES=${toString cores}
        export EXPECTED_WORKERS=${toString expected}
        ${old.buildCommand}
      '';
    });
in {
  "playwright:parallel-default" = (files "playwright-parallel-default" 8 4 {}).overrideAttrs (_: {
    passthru.bloomery = [
      "NIXLIB-PLAYWRIGHT-RUNNER-011"
      "NIXLIB-PLAYWRIGHT-RUNNER-017"
    ];
  });

  "playwright:two-cores" = (files "playwright-two-cores" 2 2 {}).overrideAttrs (_: {
    passthru.bloomery = ["NIXLIB-PLAYWRIGHT-RUNNER-011"];
  });

  "playwright:serial-pinned" = (files "playwright-serial-pinned" 8 1 {workers = 1;}).overrideAttrs (_: {
    passthru.bloomery = ["NIXLIB-PLAYWRIGHT-RUNNER-016"];
  });

  "playwright:parallel-files" = (files "playwright-parallel-files" 1 5 {workers = 5;}).overrideAttrs (_: {
    passthru.bloomery = ["NIXLIB-PLAYWRIGHT-RUNNER-012"];
  });

  "playwright:fully-parallel" =
    (suite "playwright-fully-parallel" {
      src = ../../tests/playwright-runner/rendezvous-tests;
      workers = 2;
      fullyParallel = true;
    }).overrideAttrs (_: {
      passthru.bloomery = ["NIXLIB-PLAYWRIGHT-RUNNER-013"];
    });
}
