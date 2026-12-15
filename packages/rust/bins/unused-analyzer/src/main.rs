//! Aggregate successful rustc units and skipped targets for one workspace member.
mod docs;

use std::collections::BTreeSet;
use std::io::{self, BufRead, BufReader};
use std::process::ExitCode;
use std::{env, fs};

#[derive(Default)]
struct Section {
    used: BTreeSet<String>,
    skipped: Vec<String>,
}

fn unused_extern(line: &[u8]) -> Option<String> {
    let diagnostic: serde_json::Value = serde_json::from_slice(line).ok()?;
    if diagnostic["code"]["code"] != "unused_crate_dependencies" {
        return None;
    }
    let message = diagnostic["message"].as_str()?;
    let (name, _) = message.strip_prefix("extern crate `")?.split_once('`')?;
    Some(name.to_owned())
}

impl Section {
    fn unit(&mut self, names: &str, log: impl BufRead) -> io::Result<()> {
        let mut unused = BTreeSet::new();
        for line in log.split(b'\n') {
            if let Some(name) = unused_extern(&line?) {
                unused.insert(name);
            }
        }
        self.used.extend(
            names
                .split_whitespace()
                .filter(|name| !unused.contains(*name))
                .map(str::to_owned),
        );
        Ok(())
    }
}

#[derive(Default)]
struct Analysis {
    normal: Section,
    dev: Section,
    build: Section,
}

impl Analysis {
    fn section(&mut self, kind: &str) -> io::Result<&mut Section> {
        match kind {
            "normal" => Ok(&mut self.normal),
            "dev" => Ok(&mut self.dev),
            "build" => Ok(&mut self.build),
            _ => Err(io::Error::other(format!(
                "unknown dependency section {kind}"
            ))),
        }
    }

    fn skip(&mut self, kind: &str, path: &str, enabled: &str) {
        let reason = if enabled == "0" {
            "its required-features are not enabled"
        } else {
            "outside the source selection"
        };
        let note = format!("{kind} {path} ({reason})");
        match kind {
            "build" => self.build.skipped.push(note),
            "lib" | "proc-macro" | "bin" => {
                self.normal.skipped.push(note.clone());
                self.dev.skipped.push(note);
            }
            _ => self.dev.skipped.push(note),
        }
    }

    fn notes(&self) -> String {
        let mut notes = String::new();
        for (kind, section) in [
            ("normal", &self.normal),
            ("dev", &self.dev),
            ("build", &self.build),
        ] {
            if !section.skipped.is_empty() {
                let targets = section.skipped.join("; ");
                notes.push_str(&format!(
                    "Not checking {kind} declarations: skipped {targets}.\n"
                ));
            }
        }
        notes
    }

    fn findings(&self, declarations: &str) -> io::Result<Vec<String>> {
        let mut findings = Vec::new();
        for line in declarations.lines() {
            let fields = line.split_whitespace().collect::<Vec<_>>();
            let [kind, name, package] = fields.as_slice() else {
                return Err(io::Error::other(format!("invalid declaration {line}")));
            };
            let (section, label, reason) = match *kind {
                "normal" => (
                    &self.normal,
                    "dependencies",
                    "no non-test library or binary target uses it",
                ),
                "dev" => (
                    &self.dev,
                    "dev-dependencies",
                    "no test, example, benchmark, or unit test target uses it",
                ),
                "build" => (
                    &self.build,
                    "build-dependencies",
                    "the build script does not use it",
                ),
                _ => {
                    return Err(io::Error::other(format!(
                        "unknown dependency section {kind}"
                    )));
                }
            };
            if section.skipped.is_empty() && !section.used.contains(*name) {
                findings.push(format!(
                    "{label} entry '{package}' (extern `{name}`): {reason}"
                ));
            }
        }
        Ok(findings)
    }
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mut analysis = Analysis::default();
    // The builder supplies four arguments per event, preserving spaces in paths.
    let args: Vec<_> = env::args().skip(1).collect();
    for record in args.chunks(4) {
        let [event, kind, path, value] = record else {
            return Err("incomplete analysis record".into());
        };
        match event.as_str() {
            "unit" => analysis
                .section(kind)?
                .unit(value, BufReader::new(fs::File::open(path)?))?,
            "skipped" => analysis.skip(kind, path, value),
            _ => return Err(format!("unknown event {event}").into()),
        }
    }
    if env::var("DOCTESTS")? == "1" {
        docs::scan(&env::var("DEV_EXTERNS")?, &mut analysis.dev.used)?;
    }
    let notes = analysis.notes();
    print!("{notes}");
    fs::write("_unused/notes.txt", notes)?;
    let findings = analysis.findings(&env::var("DECLARATIONS")?)?;
    if findings.is_empty() {
        return Ok(ExitCode::SUCCESS);
    }
    eprintln!(
        "UNUSED DEPENDENCY CHECK FAILED for {}",
        env::var("PKG_NAME")?
    );
    for finding in findings {
        eprintln!("  {finding}");
    }
    eprintln!(
        "Remove each entry, move it to the section whose targets use it, add `use <extern> as _;` to a target that needs it only for linking, or list the package in checks.unusedDependencies.exceptions."
    );
    Ok(ExitCode::FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-021"))]
    fn noisy_stderr_preserves_top_level_lints() {
        let log = br#"{"message":"extern crate `first` is unused","code":{"code":"unused_crate_dependencies"}}
{bad json
{"message":"extern crate `other` is unused","code":{"code":"another_lint"}}
{"children":[{"message":"extern crate `child` is unused","code":{"code":"unused_crate_dependencies"}}]}
{"code": {"code": "unused_crate_dependencies"}, "message": "extern crate \u0060last\u0060 is unused"}"#;
        let mut section = Section::default();
        section.unit("first last child other", &log[..]).unwrap();
        assert_eq!(
            section.used,
            BTreeSet::from(["other".into(), "child".into()])
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-003"))]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-004"))]
    fn one_unit_can_satisfy_only_its_own_section() {
        let mut analysis = Analysis::default();
        let lint = br#"{"code":{"code":"unused_crate_dependencies"},"message":"extern crate `dep` is unused"}"#;
        analysis.normal.unit("dep", &lint[..]).unwrap();
        analysis.dev.unit("dep", &b""[..]).unwrap();
        analysis.dev.unit("dep", &lint[..]).unwrap();
        let findings = analysis.findings("normal dep pkg\ndev dep pkg").unwrap();
        assert_eq!(
            findings,
            [
                "dependencies entry 'pkg' (extern `dep`): no non-test library or binary target uses it"
            ]
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-014"))]
    fn skips_suppress_only_eligible_sections() {
        let mut analysis = Analysis::default();
        let declarations = "normal a a\ndev b b\nbuild c c";
        analysis.skip("build", "build.rs", "1");
        assert_eq!(analysis.findings(declarations).unwrap().len(), 2);
        analysis.skip("example", "a demo.rs", "0");
        let findings = analysis.findings(declarations).unwrap();
        assert_eq!(findings.len(), 1);
        assert!(findings[0].starts_with("dependencies entry 'a'"));
        assert!(
            analysis
                .notes()
                .contains("example a demo.rs (its required-features are not enabled)")
        );
        analysis.skip("proc-macro", "src/lib.rs", "1");
        assert!(analysis.findings(declarations).unwrap().is_empty());
        assert_eq!(analysis.notes().matches("proc-macro src/lib.rs").count(), 2);
    }
}
