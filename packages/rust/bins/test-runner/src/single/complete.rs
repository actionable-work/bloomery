use crate::{process, report};
use std::collections::BTreeMap;
use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

pub(super) fn list(binary: &str, limit: Duration) -> io::Result<Vec<String>> {
    let mut list = Command::new(binary);
    list.args(["--list", "--format", "terse"]).process_group(0);
    let listing = process::capture(list, Some(limit))?;
    if !listing.success() {
        return Err(io::Error::other("could not list combined tests"));
    }
    String::from_utf8_lossy(&listing.log)
        .lines()
        .map(|line| {
            line.strip_suffix(": test")
                .or_else(|| line.strip_suffix(": benchmark"))
                .map(str::to_owned)
                .ok_or_else(|| io::Error::other("unexpected test listing"))
        })
        .collect()
}

pub(super) fn filters(name: &str, listed: &[String]) -> Vec<String> {
    let mut args = vec!["--exact".into()];
    if listed.is_empty() {
        // With no positional argument libtest runs every file.
        args.push(format!("{name}::"));
    } else {
        args.extend_from_slice(listed);
    }
    args
}

#[derive(Debug, PartialEq, Eq)]
struct Summary {
    passed: usize,
    failed: usize,
    ignored: usize,
    measured: usize,
    filtered: usize,
}

impl Summary {
    fn parse(line: &str) -> Option<Self> {
        let rest = line.strip_prefix("test result: ")?.split_once(". ")?.1;
        let mut fields = rest.split("; ");
        let mut count = |suffix: &str| fields.next()?.strip_suffix(suffix)?.parse().ok();
        Some(Self {
            passed: count(" passed")?,
            failed: count(" failed")?,
            ignored: count(" ignored")?,
            measured: count(" measured")?,
            filtered: count(" filtered out")?,
        })
    }

    fn matches(&self, selected: usize, filtered: usize) -> bool {
        self.filtered == filtered
            && self
                .passed
                .checked_add(self.failed)
                .and_then(|n| n.checked_add(self.ignored))
                .and_then(|n| n.checked_add(self.measured))
                == Some(selected)
    }
}

pub(super) struct Pass {
    summary: Summary,
    statuses: BTreeMap<String, &'static str>,
}

impl Pass {
    pub(super) fn agrees(&self, other: &Self) -> bool {
        self.summary == other.summary
            && self
                .statuses
                .iter()
                .all(|(name, status)| other.statuses.get(name).is_none_or(|found| found == status))
    }
}

// Exact filters fix membership. A child can interrupt libtest between
// printing a name and its status, so only the summary gives a reliable total.
fn pass(log: &[u8], listed: &[&str], filtered: usize, prefix: &str) -> io::Result<Pass> {
    let mut statuses = BTreeMap::new();
    let mismatch = |detail: &str| io::Error::other(format!("integration test mismatch: {detail}"));
    let text = String::from_utf8_lossy(log);
    let mut summary = None;
    for line in text
        .split_inclusive('\n')
        .filter_map(|line| line.strip_suffix('\n'))
    {
        if let Some((test, status)) = report::result(line) {
            let Some(name) = test.strip_prefix(prefix) else {
                return Err(mismatch(test));
            };
            if listed.binary_search(&test).is_err()
                || statuses.insert(name.to_owned(), status).is_some()
            {
                return Err(mismatch(test));
            }
        }
        if let Some(counts) = Summary::parse(line)
            && summary.replace(counts).is_some()
        {
            return Err(mismatch("multiple summaries"));
        }
    }
    let Some(mut summary) = summary.filter(|s| s.matches(listed.len(), filtered)) else {
        let missing = listed
            .iter()
            .filter(|name| !statuses.contains_key(name.strip_prefix(prefix).unwrap_or(name)))
            .copied()
            .collect::<Vec<_>>();
        return Err(mismatch(&format!(
            "expected {} tests and {filtered} filtered out, unconfirmed {missing:?}",
            listed.len()
        )));
    };
    // Separate binaries have no other modules to filter.
    summary.filtered = 0;
    Ok(Pass { summary, statuses })
}

pub(super) fn results<'a>(
    logs: impl Iterator<Item = &'a [u8]>,
    listed: &[String],
    requested: &[String],
    filtered: usize,
    prefix: &str,
) -> io::Result<Vec<Pass>> {
    let mut selection = requested.iter().map(String::as_str).collect::<Vec<_>>();
    selection.sort_unstable();
    let mut listing = listed.iter().map(String::as_str).collect::<Vec<_>>();
    listing.sort_unstable();
    if listing != selection || listed.iter().any(|name| !name.starts_with(prefix)) {
        return Err(io::Error::other("integration test mismatch in selection"));
    }
    logs.map(|log| pass(log, &listing, filtered, prefix))
        .collect()
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-DERIVATIONS-084"))]
fn every_pass_matches_the_selection() {
    fn names(mask: usize) -> Vec<String> {
        (0..3)
            .filter(|i| mask & (1 << i) != 0)
            .map(|i| format!("a::t{i}"))
            .collect()
    }
    fn pass(mask: usize) -> String {
        let mut log = String::new();
        for name in names(mask).iter().rev() {
            log.push_str(&format!("test {name} ... ignored\n"));
        }
        log + &format!(
            "test result: ok. 0 passed; 0 failed; {} ignored; 0 measured; 0 filtered out; done\n",
            mask.count_ones()
        )
    }
    for listed in 0..8 {
        for asked in 0..8 {
            for returned in 0..8 {
                let logs = [pass(listed), pass(returned)];
                let valid = results(
                    logs.iter().map(String::as_bytes),
                    &names(listed),
                    &names(asked),
                    0,
                    "a::",
                )
                .is_ok();
                assert_eq!(valid, listed == asked && asked == returned);
            }
        }
    }
    let reversed = names(7).into_iter().rev().collect::<Vec<_>>();
    assert!(
        results(
            std::iter::once(pass(7).as_bytes()),
            &names(7),
            &reversed,
            0,
            "a::"
        )
        .is_ok()
    );
    let duplicate = b"test a::t0 ... ignored\ntest a::t0 ... ignored\ntest result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; done\n";
    assert!(
        results(
            std::iter::once(duplicate.as_slice()),
            &names(1),
            &names(1),
            0,
            "a::"
        )
        .is_err()
    );
}
