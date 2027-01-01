//! Plan and execute a shared integration test binary.
mod complete;
mod output;
mod plan;

use crate::{Run, process};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::io::{self, Write};
use std::process::Command;
use std::time::Duration;

const BINARY: &str = "./_bloomery_shared_tests";

#[derive(Default)]
pub(super) struct Program {
    total: usize,
    listed: BTreeMap<String, Vec<String>>,
}

impl Program {
    fn compile(
        plan: &plan::Plan,
        flags: &[String],
        limit: Duration,
        out: &mut impl Write,
    ) -> io::Result<Self> {
        let mut command = Command::new(env::var_os("RUSTC").expect("RUSTC"));
        command
            .env("CARGO_CRATE_NAME", "bloomery_shared")
            .arg("--test")
            .arg("_bloomery_shared.rs")
            .args(["--crate-name", "bloomery_shared"])
            .args(flags);
        let _sources = plan.write(&mut command)?;
        command.args(["-o", BINARY]);
        let build = process::capture(command, None)?;
        if !build.success() {
            return Err(io::Error::other("combined compilation failed"));
        }
        out.write_all(&build.log)?;
        let mut program = Self::default();
        for name in plan.files.keys() {
            program.listed.insert(name.clone(), Vec::new());
        }
        for test in complete::list(BINARY, limit)? {
            let module = test.split("::").next().unwrap();
            let Some(filters) = program.listed.get_mut(module) else {
                return Err(io::Error::other("shared helper contains tests"));
            };
            filters.push(test);
            program.total += 1;
        }
        for (name, file) in &plan.files {
            let listed: BTreeSet<_> = program.listed[name].iter().collect();
            if let Some(missing) = file.expected.iter().find(|test| !listed.contains(test)) {
                writeln!(
                    out,
                    "Own test program for {}: missing combined test {missing}",
                    file.path
                )?;
                // Its remaining tests still contribute to libtest's filtered count.
                program.listed.remove(name);
            }
        }
        Ok(program)
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.listed.contains_key(name)
    }

    pub(super) fn verification_summary(
        &self,
        out: &mut impl Write,
        names: &[&str],
    ) -> io::Result<()> {
        let skipped: Vec<_> = names
            .iter()
            .copied()
            .filter(|name| !self.contains(name))
            .collect();
        if !skipped.is_empty() {
            writeln!(out, "Verification summary: skipped {}", skipped.join(", "))?;
        }
        Ok(())
    }

    pub(super) fn run(&self, name: &str, limit: Duration, verify: bool) -> io::Result<Run> {
        let separate = format!("./_test_{name}");
        let Some(listed) = self.listed.get(name) else {
            return process::test(&separate, &[], limit);
        };
        let filters = complete::filters(name, listed);
        let mut run = process::test(BINARY, &filters, limit)?;
        if run.success() {
            let requested = if listed.is_empty() {
                &[][..]
            } else {
                &filters[1..]
            };
            let prefix = format!("{name}::");
            let combined = complete::results(
                run.passes(),
                listed,
                requested,
                self.total - listed.len(),
                &prefix,
            )
            .map_err(|error| with_log(error, &run))?;
            if verify {
                let original = complete::list(&separate, limit)?;
                let reference = process::test(&separate, &[], limit)?;
                if !reference.success() {
                    return Ok(reference);
                }
                let passes = complete::results(reference.passes(), &original, &original, 0, "")
                    .map_err(|error| with_log(error, &reference))?;
                let mut expected: Vec<_> = listed
                    .iter()
                    .map(|s| s.strip_prefix(&prefix).unwrap())
                    .collect();
                expected.sort_unstable();
                let mut names = original;
                names.sort_unstable();
                if names != expected
                    || passes.len() != combined.len()
                    || !combined.iter().zip(&passes).all(|(a, b)| a.agrees(b))
                {
                    let error = io::Error::other("integration test mismatch between programs");
                    return Err(with_log(with_log(error, &run), &reference));
                }
            }
        }
        run.log = output::restore(name, &run.log);
        Ok(run)
    }
}

fn with_log(error: io::Error, run: &Run) -> io::Error {
    io::Error::other(format!("{}\n{error}", String::from_utf8_lossy(&run.log)))
}

pub(super) fn build(
    out: &mut impl Write,
    files: &[String],
    flags: &[String],
    limit: Duration,
) -> io::Result<Program> {
    let plan = plan::Plan::new(files, out)?;
    let program = if plan.files.is_empty() {
        Program::default()
    } else {
        match Program::compile(&plan, flags, limit, out) {
            Ok(program) => program,
            Err(reason) => {
                for file in plan.files.values() {
                    writeln!(out, "Own test program for {}: {reason}", file.path)?;
                }
                Program::default()
            }
        }
    };
    Ok(program)
}
