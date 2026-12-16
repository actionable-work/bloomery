{
  pkgs,
  serial,
  parallelLog,
  timeoutLog,
}:
pkgs.runCommand "test-timings" {
  passthru.bloomery = [
    "NIXLIB-GRAPH-DERIVATIONS-057"
    "NIXLIB-GRAPH-DERIVATIONS-058"
    "NIXLIB-GRAPH-DERIVATIONS-059"
    "NIXLIB-GRAPH-DERIVATIONS-060"
    "NIXLIB-GRAPH-DERIVATIONS-061"
  ];
} ''
  test "$(ls -A ${serial})" = test-summary.txt
  echo 'tests passed for runner' | diff -u - ${serial}/test-summary.txt
  grep -Ex 'test nested::timed \.\.\. ok <[0-9]+\.[0-9]{3}s>' ${parallelLog}
  grep -Fx 'test nested::skipped ... ignored, fixture' ${parallelLog}
  grep -Ex 'test first \.\.\. FAILED <[0-9]+\.[0-9]{3}s>' ${parallelLog}
  grep -Fx -- '---- first stdout ----' ${parallelLog}
  grep -F 'test result: FAILED.' ${parallelLog}
  grep -Fx 'first failure' ${parallelLog}

  test_record() {
    local log=$1 kind=$2 binary=$3 test=$4 status=$5 ms=$6
    local pattern
    printf -v pattern '@bloomery-test \{"kind":"%s","binary":"%s","test":"%s","status":"%s","exec_time_ms":%s\}' \
      "$kind" "$binary" "$test" "$status" "$ms"
    grep -Ex "$pattern" "$log"
  }
  binary_records() {
    grep '^@bloomery-test-binary ' "$1" |
      sed -E '/"wall_time_ms":0\.000\}$/!s/,"cpu_time_ms":[0-9]+,"wall_time_ms":[0-9]+\.[0-9]{3}\}$/}/'
  }

  log=${parallelLog}
  test "$(grep -c '^@bloomery-test ' "$log")" = 6
  test_record "$log" unit runner nested::expected ok '[0-9]+'
  test_record "$log" unit runner nested::skipped ignored 0
  test_record "$log" unit runner nested::timed ok '[1-9][0-9]+'
  test_record "$log" integration first first failed '[0-9]+'
  test_record "$log" integration second second failed '[0-9]+'
  test_record "$log" integration third third ok '[0-9]+'
  binary_records "$log" > actual
  diff -u - actual <<'LOG'
  @bloomery-test-binary {"kind":"unit","binary":"runner","plain_runner":true,"status":"ok"}
  @bloomery-test-binary {"kind":"integration","binary":"first","plain_runner":true,"status":"failed"}
  @bloomery-test-binary {"kind":"integration","binary":"second","plain_runner":true,"status":"failed"}
  @bloomery-test-binary {"kind":"integration","binary":"third","plain_runner":true,"status":"ok"}
  LOG

  check_timeout() {
    local log=$1 kind=$2 name=$3
    test "$(grep '^Still running:' "$log")" = 'Still running: slow'
    test "$(grep -c '^@bloomery-test ' "$log")" = 2
    grep -F '"test":"quoted\"\\path","status":"ok","exec_time_ms":1234}' "$log"
    test_record "$log" "$kind" "$name" finished ok 60008
    binary_records "$log" > actual
    diff -u - actual <<LOG
  @bloomery-test-binary {"kind":"$kind","binary":"$name","plain_runner":true,"status":"timeout"}
  LOG
  }
  check_timeout ${timeoutLog "src/lib.rs"} unit runner
  check_timeout ${timeoutLog "tests/slow.rs"} integration slow
  touch "$out"
''
