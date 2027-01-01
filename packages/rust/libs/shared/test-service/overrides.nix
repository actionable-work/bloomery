{pkgs, ...}: let
  fixture =
    pkgs.runCommand "test-service-fixture" {
      nativeBuildInputs = [pkgs.stdenv.cc];
    } ''
      mkdir -p "$out/bin"
      ${pkgs.rustc}/bin/rustc --edition=2024 ${./test-fixtures/service.rs} -o "$out/bin/service"
    '';
in {
  testOnlyFileset = ./src/tests.rs;
  test.env.BLOOMERY_TEST_SERVICE = "${fixture}/bin/service";
}
