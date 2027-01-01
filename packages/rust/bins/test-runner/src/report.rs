use std::collections::BTreeSet;
use std::io::{self, Write};
use std::time::Duration;

use crate::Run;

enum Event {
    Warning,
    Result(&'static str, u64),
}

fn parse(line: &str) -> Option<(&str, Event)> {
    let (name, rest) = line.strip_prefix("test ")?.split_once(' ')?;
    if name.is_empty() {
        return None;
    }
    let rest = rest.strip_prefix("- should panic ").unwrap_or(rest);
    if let Some(seconds) = rest.strip_prefix("has been running for over ") {
        seconds.strip_suffix(" seconds")?.parse::<u64>().ok()?;
        return Some((name, Event::Warning));
    }
    let result = rest.strip_prefix("... ")?;
    if result == "ignored" || result.starts_with("ignored, ") {
        return Some((name, Event::Result("ignored", 0)));
    }
    let (status, time) = result.strip_suffix("s>")?.split_once(" <")?;
    let status = match status {
        "ok" => "ok",
        "FAILED" => "failed",
        _ => return None,
    };
    let (seconds, fraction) = time.split_once('.')?;
    if fraction.len() != 3 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ms = seconds
        .parse::<u64>()
        .ok()?
        .checked_mul(1000)?
        .checked_add(fraction.parse().ok()?)?;
    Some((name, Event::Result(status, ms)))
}

pub(crate) fn result(line: &str) -> Option<(&str, &'static str)> {
    match parse(line)? {
        (name, Event::Result(status, _)) => Some((name, status)),
        _ => None,
    }
}

impl Run {
    pub fn replay(
        &self,
        out: &mut impl Write,
        kind: &str,
        name: &str,
        limit: Duration,
    ) -> io::Result<()> {
        out.write_all(&self.log)?;
        writeln!(out)?;
        let binary = serde_json::to_string(name)?;
        let log = String::from_utf8_lossy(&self.log);
        let mut running = BTreeSet::new();
        // Only complete lines count. Captured panic text can mimic results.
        for line in log
            .split_inclusive('\n')
            .filter_map(|line| line.strip_suffix('\n'))
            .take_while(|line| *line != "failures:")
        {
            match parse(line) {
                Some((test, Event::Warning)) => {
                    running.insert(test);
                }
                Some((test, Event::Result(status, ms))) => {
                    running.remove(test);
                    let test = serde_json::to_string(test)?;
                    writeln!(
                        out,
                        r#"@bloomery-test {{"kind":"{kind}","binary":{binary},"test":{test},"status":"{status}","exec_time_ms":{ms}}}"#
                    )?;
                }
                None => {}
            }
        }
        let status = match self.exit {
            Some(exit) if exit.success() => "ok",
            Some(_) => "failed",
            None => {
                let label = if kind == "unit" {
                    "Unit"
                } else {
                    "Integration"
                };
                writeln!(
                    out,
                    "{label} test {name} timed out after {}s",
                    limit.as_secs()
                )?;
                for test in running {
                    writeln!(out, "Still running: {test}")?;
                }
                "timeout"
            }
        };
        let plain = std::env::var_os("BLOOMERY_SCHEDULE").is_none();
        let cpu = self.cpu.as_micros().div_ceil(1000);
        let ms = self.elapsed.as_millis();
        let fraction = self.elapsed.subsec_micros() % 1000;
        writeln!(
            out,
            r#"@bloomery-test-binary {{"kind":"{kind}","binary":{binary},"plain_runner":{plain},"status":"{status}","cpu_time_ms":{cpu},"wall_time_ms":{ms}.{fraction:03}}}"#
        )
    }
}
