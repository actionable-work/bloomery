{
  pkgs,
  lib,
  fetched,
  fetchedLock,
}: let
  gitFixture = overrides: repo: subdir: fetched overrides "git" (./fixtures/git + "/${repo}") (fetchedLock subdir);
  gitConsumer = repo: subdir: let
    fixture = gitFixture {} repo subdir;
    src = fixture.crates."different-name-0.1.0".src;
  in
    assert lib.hasSuffix "/${subdir}" (toString src);
    assert builtins.pathExists "${src}/ignored.txt";
    assert !(builtins.pathExists "${src}/src/child");
      fixture.crates."fetched-consumer-0.1.0";
  overridden = gitFixture {different-name.src = ./crates/different-name;} "virtual" "packages/rust/libs/x";
  rejected = subdir: !(builtins.tryEval (gitFixture {} "nested" subdir).crates."different-name-0.1.0".drvPath).success;
in
  assert !(builtins.pathExists "${overridden.crates."different-name-0.1.0".src}/ignored.txt");
  assert builtins.all rejected [null "" "../x" "/x" "missing" "." "src"];
    pkgs.runCommand "validate-git-sources" {
      passthru.bloomery = [
        "NIX-SOURCES-FILESETS-016"
        "NIX-SOURCES-FILESETS-017"
        "NIX-SOURCES-FILESETS-018"
        "NIX-SOURCES-FILESETS-019"
      ];
    } ''
      test -e ${overridden.crates."fetched-consumer-0.1.0"}
      test -e ${gitConsumer "virtual" "packages/rust/libs/x"}
      test -e ${gitConsumer "shallow" "crates/x"}
      test -e ${gitConsumer "nested" "crates/x"}
      touch "$out"
    ''
