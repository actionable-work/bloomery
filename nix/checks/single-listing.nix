{
  pkgs,
  runner,
  seeded,
}: let
  listing = pkgs.writeShellScript "listing" ''
    case "$scenario" in
      zero|wrong|status|extra|filtered|late|missing)
        if [[ $1 == --list ]]; then
          echo 'a::one: test'
        elif [[ $scenario == missing || ( $scenario == late && "$*" == *"--shuffle-seed 2"* ) ]]; then
          echo interrupted
          exit 0
        elif [[ $scenario == wrong ]]; then
          echo 'test a::two ... ok <0.000s>'
        elif [[ $scenario != zero ]]; then
          echo 'test a::one ... ok <0.000s>'
        fi
        if [[ $1 != --list ]]; then
          passed=1 filtered=0
          if [[ $scenario == zero ]]; then passed=0; fi
          if [[ $scenario == filtered ]]; then filtered=1; fi
          echo "test result: ok. $passed passed; 0 failed; 0 ignored; 0 measured; $filtered filtered out; done"
        fi ;;
      failed) exit 1 ;;
      unexpected) echo diagnostic ;;
      helper) echo 'helper::generated: test' ;;
    esac
  '';
  separate = pkgs.writeShellScript "separate" ''
    if [[ $scenario == status ]]; then
      if [[ $1 == --list ]]; then echo 'one: test'; else echo 'test one ... ignored'; fi
    elif [[ $scenario == extra ]]; then
      if [[ $1 == --list ]]; then echo 'one: test'; echo 'two: test'
      else echo 'test one ... ok <0.000s>'; echo 'test two ... ok <0.000s>'; fi
    fi
    if [[ $1 != --list ]]; then
      passed=0 ignored=0
      if [[ $scenario == status ]]; then ignored=1; fi
      if [[ $scenario == extra ]]; then passed=2; fi
      echo "test result: ok. $passed passed; 0 failed; $ignored ignored; 0 measured; 0 filtered out; done"
    fi
  '';
  compiler = pkgs.writeShellScript "fake-compiler" ''
    echo "$2" >> calls
    if [[ $2 == _bloomery_shared.rs ]]; then
      ln -sf ${listing} "$6"
    else
      ln -sf ${separate} "$6"
    fi
  '';
in
  pkgs.runCommand "single-listing" {
    passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-073" "NIXLIB-GRAPH-DERIVATIONS-084" "NIXLIB-GRAPH-DERIVATIONS-085" "NIXLIB-GRAPH-DERIVATIONS-104"];
  } ''
    mkdir tests
    touch tests/a.rs tests/b.rs
    function retry() {
      : > calls
      scenario=$1 RUSTC=${compiler} NIX_BUILD_CORES=1 ${runner} 30 serial --single-program tests/*.rs -- | tee log
      diff -u <(printf '%s\n' _bloomery_shared.rs tests/a.rs tests/b.rs) calls
      for file in tests/a.rs tests/b.rs; do
        grep -Fx "Own test program for $file: $2" log
      done
    }
    retry failed 'could not list combined tests'
    retry unexpected 'unexpected test listing'
    retry helper 'shared helper contains tests'
    scenario=failed RUSTC=${compiler} ${runner} 30 serial --verify-single-program tests/*.rs -- > log
    tail -n 1 log | grep -Fx 'Verification summary: skipped a, b' || echo summary >> errors
    grep -F 'Verification skipped for a' log || echo skipped >> errors
    for case in zero wrong status extra filtered missing late; do
      binary=${runner}
      if [[ $case == late ]]; then binary=${seeded}; fi
      mode=--single-program
      if [[ $case == status || $case == extra ]]; then mode=--verify-single-program; fi
      if BLOOMERY_SCHEDULE=soak:2 scenario=$case RUSTC=${compiler} "$binary" 30 serial "$mode" tests/a.rs -- > log; then
        echo "accepted $case" >> errors
      elif ! grep -q 'integration test mismatch' log; then
        echo "missing diagnostic for $case" >> errors
      elif [[ $case == missing || $case == late ]]; then
        grep -F interrupted log || echo "lost log for $case" >> errors
        grep -F a::one log || echo "lost name for $case" >> errors
      fi
    done
    if [[ -f errors ]]; then cat errors; exit 1; fi
    touch "$out"
  ''
