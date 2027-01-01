use super::*;
use std::fs;

const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

fn entry(name: &str, version: &str) -> Entry {
    Entry {
        name: name.into(),
        version: version.into(),
        source: Some(REGISTRY.into()),
        path_text: format!("app (1.0.0) -> {name} ({version})"),
        ..Entry::default()
    }
}

fn config(outcome: Outcome) -> Config {
    Config {
        database: "src/rustsec-db".into(),
        index: None,
        ignore_advisories: vec![],
        informational: HashMap::from([
            ("unsound".into(), outcome),
            ("unmaintained".into(), outcome),
        ]),
    }
}

fn scan(entries: &[Entry], cfg: &Config) -> Findings {
    let mut findings = Findings::default();
    cfg.scan("app-1.0.0", entries, &mut findings).unwrap();
    findings
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-004"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-031"))]
fn loads_fenced_records() {
    let records = index::load(&config(Outcome::Warn).database).unwrap();
    assert_eq!(
        records.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
        [
            "RUSTSEC-2024-1001",
            "RUSTSEC-2024-1002",
            "RUSTSEC-2024-1003",
            "RUSTSEC-2024-1004",
            "CVE-2024-9999"
        ]
    );
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-035"))]
fn linked_folders_and_files_are_refused() {
    let root = std::env::temp_dir().join(format!("policy-links-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let source = fs::canonicalize(config(Outcome::Warn).database).unwrap();
    fs::copy(
        source.join("RUSTSEC-2024-1001.md"),
        root.join("RUSTSEC-2024-1001.md"),
    )
    .unwrap();
    assert_eq!(index::load(&root).unwrap().len(), 1);
    for (name, target) in [
        ("rust", source.join("rust")),
        ("RUSTSEC-2024-1002.md", source.join("RUSTSEC-2024-1002.md")),
    ] {
        let link = root.join(name);
        std::os::unix::fs::symlink(target, &link).unwrap();
        let error = index::load(&root).err().unwrap();
        assert!(error.contains(name), "{error}");
        fs::remove_file(link).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-004"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-005"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-013"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-032"))]
fn affected_versions_and_messages() {
    let f = scan(
        &[
            entry("crate-a", "1.2.2"),
            entry("crate-a", "1.2.3"),
            entry("crate-a", "1.3.4"),
            entry("crate-a", "0.1.0"),
            entry("crate-a", "1.1.1"),
            entry("crate-b", "1.0.0"),
            entry("crate-b", "2.0.0"),
        ],
        &config(Outcome::Warn),
    );
    assert_eq!(
        f.violations,
        [
            "app-1.0.0 policy finding: crate-a-1.2.2 RUSTSEC-2024-1001: crate-a memory safety issue\n  path: app (1.0.0) -> crate-a (1.2.2)"
        ]
    );
    assert_eq!(
        f.warnings,
        [
            "app-1.0.0 policy finding: crate-b-1.0.0 RUSTSEC-2024-1002: crate-b is unmaintained\n  path: app (1.0.0) -> crate-b (1.0.0)"
        ]
    );
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-007"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-017"))]
fn source_withdrawals_and_ignored_ids() {
    let mut cfg = config(Outcome::Deny);
    let mut entries = vec![entry("crate-c", "0.9.0")];
    for source in [
        "git+https://example.com/crate-a",
        "registry+https://example.com/index",
        "registry+https://github.com/rust-lang/crates.io-index-other",
    ] {
        entries.push(Entry {
            source: Some(source.into()),
            ..entry("crate-a", "1.0.0")
        });
    }
    let f = scan(&entries, &cfg);
    assert!(f.violations.is_empty() && f.warnings.is_empty());
    assert!(crates_io(Some("sparse+https://index.crates.io/")));
    cfg.ignore_advisories.push("RUSTSEC-2024-1001".into());
    cfg.ignore_advisories.push("RUSTSEC-2024-1002".into());
    let f = scan(
        &[entry("crate-a", "1.0.0"), entry("crate-b", "1.0.0")],
        &cfg,
    );
    assert!(f.violations.is_empty() && f.warnings.is_empty());
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-006"))]
fn informational_severity() {
    let entries = [entry("crate-b", "1.0.0")];
    let mut cfg = config(Outcome::Warn);
    cfg.informational.clear();
    assert_eq!(scan(&entries, &cfg).warnings.len(), 1);
    cfg.informational.insert("unknown".into(), Outcome::Deny);
    assert_eq!(scan(&entries, &cfg).violations.len(), 1);
    cfg = config(Outcome::Warn);
    assert_eq!(scan(&entries, &cfg).warnings.len(), 1);
    assert_eq!(scan(&entries, &config(Outcome::Deny)).violations.len(), 1);
    let f = scan(&entries, &config(Outcome::Ignore));
    assert!(f.warnings.is_empty() && f.violations.is_empty());
    cfg.informational.insert("unsound".into(), Outcome::Deny);
    assert_eq!(scan(&[entry("crate-d", "2.0.0")], &cfg).violations.len(), 1);
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-008"))]
fn unsupported_data_fails_before_matching() {
    let mut cfg = config(Outcome::Warn);
    cfg.database = std::env::temp_dir().join(format!("policy-{}", std::process::id()));
    fs::create_dir(&cfg.database).unwrap();
    let path = cfg.database.join("RUSTSEC-2024-9999.md");
    let header = "```toml\n[advisory]\nid = 'RUSTSEC-2024-9999'\npackage = 'crate-a'\n";
    assert!(Advisory::parse(&format!("{header}```\n")).is_err());
    for bad in [">> 1.0.0", "*, >=1"] {
        let text = format!("{header}[versions]\npatched = ['{bad}']\n```\n# bad selector");
        assert!(Advisory::parse(&text).is_err());
        fs::write(&path, text).unwrap();
        for entries in [vec![], vec![entry("crate-a", "1.0.0")]] {
            let err = cfg
                .scan("app", &entries, &mut Findings::default())
                .unwrap_err();
            assert!(err.contains("RUSTSEC-2024-9999.md"));
            assert!(err.contains("unsupported version selector") && err.contains(bad));
        }
    }
    fs::write(&path, [0xff]).unwrap();
    let err = cfg.scan("app", &[], &mut Findings::default()).unwrap_err();
    assert!(err.contains("RUSTSEC-2024-9999.md"));
    fs::remove_dir_all(cfg.database).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-004"))]
fn bounded_safe_ranges_match_ordered_model() {
    // Ordinal releases give an independent precedence table, including numeric suffixes.
    let suffixes = ["-beta.2", "-beta.10", ""];
    let mut versions = vec![];
    for major in 0..=1 {
        for minor in 0..=1 {
            for patch in 0..=1 {
                for (release, suffix) in suffixes.iter().enumerate() {
                    versions.push((
                        (major, minor, patch),
                        release,
                        format!("{major}.{minor}.{patch}{suffix}"),
                    ));
                }
            }
        }
    }
    let mut advisory = Advisory::parse(include_str!("../rustsec-db/RUSTSEC-2024-1001.md")).unwrap();
    for (low, l, lower) in &versions {
        for (high, h, upper) in &versions {
            let selector = format!(">= {lower}, < {upper}");
            advisory.safe = vec![selector.clone()];
            for (core, r, version) in &versions {
                let opted_in = *r == 2 || (core == low && *l != 2) || (core == high && *h != 2);
                let safe = opted_in && (low, l) <= (core, r) && (core, r) < (high, h);
                assert_eq!(
                    advisory
                        .is_safe(&Version::locked(version).unwrap())
                        .unwrap(),
                    safe,
                    "{selector} {version}"
                );
            }
        }
    }
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-034"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-031"))]
fn prepared_findings_equal_direct_findings() {
    let index_path = std::env::temp_dir().join(format!("prepared-{}", std::process::id()));
    prepare(&config(Outcome::Warn).database, &index_path).unwrap();
    let mut entries = Vec::new();
    for name in ["crate-a", "crate-b", "crate-c", "crate-d", "other"] {
        for version in ["0.9.0", "1.0.0", "1.2.3", "1.3.0", "2.0.0-beta.1", "3.0.0"] {
            entries.push(entry(name, version));
        }
    }
    for outcome in [Outcome::Warn, Outcome::Deny, Outcome::Ignore] {
        let mut cfg = config(outcome);
        let direct = scan(&entries, &cfg);
        cfg.index = Some(index_path.clone());
        let prepared = scan(&entries, &cfg);
        assert_eq!(direct.warnings, prepared.warnings);
        assert_eq!(direct.violations, prepared.violations);
    }
    fs::remove_file(index_path).unwrap();
}
