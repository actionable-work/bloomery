{lib, ...}: {
  testOnlyFileset = lib.fileset.unions [
    ./src/tree_tests.rs
    ./src/wait_tests.rs
  ];
}
