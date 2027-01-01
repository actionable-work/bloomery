mod licenses;
mod vulnerabilities;
mod yanked;

use serde::Deserialize;
use std::{env, fs, process::ExitCode};

#[derive(Deserialize)]
#[serde(tag = "family", content = "config", rename_all = "lowercase")]
enum Policy {
    Licenses(licenses::Config),
    Yanked(yanked::Config),
    Vulnerabilities(vulnerabilities::Config),
}

#[derive(Deserialize)]
struct Input {
    member: String,
    entries: Vec<Entry>,
    policy: Policy,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Entry {
    name: String,
    version: String,
    path_text: String,
    license: Option<String>,
    yanked: Option<bool>,
    published: Option<String>,
    source: Option<String>,
    #[serde(default)]
    is_workspace: bool,
}

#[derive(Default)]
struct Findings {
    expiries: std::collections::BTreeMap<String, u64>,
    warnings: Vec<String>,
    violations: Vec<String>,
}

impl Entry {
    fn message(&self, member: &str, detail: &str) -> String {
        format!(
            "{member} policy finding: {}-{} {detail}\n  path: {}",
            self.name, self.version, self.path_text
        )
    }
}

fn check(input: Input) -> Result<Findings, String> {
    let mut findings = Findings::default();
    match input.policy {
        Policy::Licenses(config) => config.scan(&input.member, &input.entries, &mut findings),
        Policy::Yanked(config) => config.scan(&input.member, &input.entries, &mut findings)?,
        Policy::Vulnerabilities(config) => {
            config.scan(&input.member, &input.entries, &mut findings)?
        }
    }
    Ok(findings)
}

fn run() -> Result<Findings, String> {
    let path = env::args_os()
        .nth(1)
        .ok_or("expected a policy input file")?;
    if path == "--prepare-rustsec" {
        let mut args = env::args_os().skip(2);
        let root = args.next().ok_or("expected database")?;
        let out = args.next().ok_or("expected output")?;
        vulnerabilities::prepare(root.as_ref(), out.as_ref())?;
        return Ok(Findings::default());
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let findings = check(serde_json::from_slice(&bytes).map_err(|e| e.to_string())?)?;
    if !findings.expiries.is_empty()
        && let Some(output) = env::args_os().nth(2)
    {
        let deadlines = findings
            .expiries
            .iter()
            .map(|(key, end)| format!("{end} {key}\n"))
            .collect::<String>();
        fs::write(output, deadlines).map_err(|e| e.to_string())?;
    }
    Ok(findings)
}

fn main() -> ExitCode {
    let findings = match run() {
        Ok(findings) => findings,
        Err(error) => {
            eprintln!("bloomery: {error}");
            return ExitCode::FAILURE;
        }
    };
    for message in findings.warnings.iter().chain(&findings.violations) {
        eprintln!("{message}");
    }
    if findings.violations.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
