// Only rewrite libtest fields. In particular, panic bodies can contain
// arbitrary test names, apparent result lines and non-UTF8 diagnostics.
pub(super) fn restore(module: &str, log: &[u8]) -> Vec<u8> {
    let prefix = format!("{module}::");
    let mut result = Vec::with_capacity(log.len());
    let mut failures = 0;
    for bytes in log.split_inclusive(|&b| b == b'\n') {
        let Ok(line) = std::str::from_utf8(bytes) else {
            result.extend_from_slice(bytes);
            continue;
        };
        if line == "failures:\n" {
            failures += 1;
        }
        if line.starts_with("test result: ")
            && let Some((before, tail)) = line.split_once(" measured; ")
            && let Some((_, after)) = tail.split_once(" filtered out;")
        {
            result
                .extend_from_slice(format!("{before} measured; 0 filtered out;{after}").as_bytes());
            failures = 0;
            continue;
        }
        let field = match failures {
            0 => "test ",
            1 if line.ends_with(" stdout ----\n") => "---- ",
            1 if line.contains("panicked at") => "thread '",
            2 => "    ",
            _ => "",
        };
        if !field.is_empty()
            && let Some(rest) = line
                .strip_prefix(field)
                .and_then(|s| s.strip_prefix(&prefix))
        {
            result.extend_from_slice(field.as_bytes());
            result.extend_from_slice(rest.as_bytes());
        } else {
            result.extend_from_slice(bytes);
        }
    }
    result
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-072"))]
fn restore_only_libtest_names_across_repeated_runs() {
    let input = b"test a::nested::case ... FAILED
failures:
---- a::nested::case stdout ----
thread 'a::nested::case' panicked at src
test a::fake ... ok
\xff
failures:
    a::nested::case
test result: FAILED. 0 measured; 3 filtered out; done
test a::next ... ok
";
    let expected = b"test nested::case ... FAILED
failures:
---- nested::case stdout ----
thread 'nested::case' panicked at src
test a::fake ... ok
\xff
failures:
    nested::case
test result: FAILED. 0 measured; 0 filtered out; done
test next ... ok
";
    assert_eq!(restore("a", input), expected);
}
