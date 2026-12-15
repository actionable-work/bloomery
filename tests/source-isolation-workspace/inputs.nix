{
  pkgs,
  workspace,
  harnessSource,
}: let
  playwrightTest = import ../../lib/playwright {inherit pkgs;};
  playwright = variant: let
    snapshot = builtins.path {
      name = "snapshot";
      path = ./fixtures + "/${variant}";
    };
  in
    (playwrightTest {
      name = "isolated-playwright";
      src = "${snapshot}/crates/app/tests";
      serverCommand = "true";
    }).drvPath;
  base = playwright "base";
in {
  source-isolation-playwright = pkgs.runCommand "source-isolation-playwright" {
    passthru.bloomery = ["NIX-SOURCES-IDENTITY-013"];
  } (assert base == playwright "unselected"; assert base != playwright "test-fixture"; "touch $out");
  source-isolation-readme =
    pkgs.runCommand "source-isolation-readme" {
      passthru.bloomery = ["NIX-SOURCES-FILESETS-014"];
    } ''
      test -f "${harnessSource}/README.md"
      test -e "${workspace.crates."isolation-harness-0.1.0"}"
      touch "$out"
    '';
}
