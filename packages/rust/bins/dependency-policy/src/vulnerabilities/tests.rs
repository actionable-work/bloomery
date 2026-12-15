use super::*;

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
fn loads_v3_and_v4() {
    let mut records = vec![];
    load(&config(Outcome::Warn).database, &mut records).unwrap();
    assert_eq!(
        records.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
        [
            "RUSTSEC-2024-1001",
            "RUSTSEC-2024-1002",
            "RUSTSEC-2024-1003",
            "RUSTSEC-2024-1004"
        ]
    );
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-004"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-005"))]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-POLICY-013"))]
fn affected_versions_and_messages() {
    let f = scan(
        &[
            entry("crate-a", "1.2.2"),
            entry("crate-a", "1.2.3"),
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
    let header = "---\nid = 'RUSTSEC-2024-9999'\npackage = 'crate-a'\n";
    assert!(Advisory::parse(&format!("{header}---\n")).is_err());
    for bad in [">> 1.0.0", "*, >=1"] {
        let text = format!("{header}[versions]\npatched = ['{bad}']\n---\n# bad selector");
        assert!(Advisory::parse(&text).is_err());
        fs::write(&path, text).unwrap();
        for entries in [vec![], vec![entry("crate-a", "1.0.0")]] {
            let err = cfg
                .scan("app", &entries, &mut Findings::default())
                .unwrap_err();
            assert!(err.contains("unsupported version selector") && err.contains(bad));
        }
    }
    fs::remove_dir_all(cfg.database).unwrap();
}
