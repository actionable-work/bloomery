{
  pkgs,
  root,
}:
pkgs.runCommand "bloomery-daemon-bench" {
  nativeBuildInputs = [pkgs.python3];
  passthru.bloomery = ["CLI-INTERFACE-COMMANDS-035"];
} ''
  export BLOOMERY_BENCH_FIXTURE=${root}/tests/daemon-bench
  export BLOOMERY_BENCH_LOCK=${root}/tests/template-nix/flake.lock
  python3 - <<'PYTHON'
  import runpy
  import tempfile
  from pathlib import Path
  bench = runpy.run_path("${root}/packages/rust/libs/cli/cli-app/src/commands/bench.py")
  for load, occupied in [(2.01, False), (0, True)]:
      try:
          bench["refuse"](False, 8, load, occupied)
      except SystemExit as error:
          assert "--force" in str(error)
      else:
          raise AssertionError("busy machine accepted")
      bench["refuse"](True, 8, load, occupied)
  bench["refuse"](False, 8, 2, False)
  with tempfile.TemporaryDirectory() as tmp:
      first, second = [bench["fixture"](Path(tmp), i) for i in range(2)]
      assert (first / "nonce").read_bytes() != (second / "nonce").read_bytes()
      assert "inherit nonce" in (first / "flake.nix").read_text()
  PYTHON
  touch "$out"
''
