use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

fn run(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
    assert!(
        out.status.success(),
        "{cmd:?}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

struct Scenario<'a> {
    id: &'a str,
    mutation: &'a str,
    target: &'a str,
}

fn fixture(name: &str) -> PathBuf {
    let root = env::temp_dir().join(name);
    fs::create_dir(&root).unwrap();
    run(Command::new("cp")
        .args([
            "-r",
            "--no-preserve=mode",
            &format!("benchmarks/fixtures/{name}/."),
        ])
        .arg(&root));
    root
}

fn edit(root: &Path, s: &Scenario, nonce: &str) {
    let path = root.join(s.target);
    let original =
        fs::read_to_string(Path::new("benchmarks/fixtures/simple").join(s.target)).unwrap();
    fs::write(path, format!("{original}\n// benchmark-nonce: {nonce}\n")).unwrap();
}

fn nix(program: &str, source: &Path, root: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.arg(env::args().nth(1).unwrap())
        .args(["--arg", "source"])
        .arg(source)
        .args(["--arg", "fixture"])
        .arg(root);
    cmd
}

type Graph = BTreeSet<String>;
fn closure(json: &Path, selector: &str) -> Graph {
    let paths = run(Command::new("jq").args(["-er", selector]).arg(json));
    let deps = run(Command::new("nix-store").arg("-qR").args(paths.lines()));
    let graph: Graph = deps
        .lines()
        .filter(|p| p.ends_with(".drv"))
        .map(String::from)
        .collect();
    assert!(!graph.is_empty());
    graph
}

type Metrics = BTreeMap<String, usize>;

fn graph_selection(mutation: bool) -> (&'static str, &'static str) {
    if mutation {
        ("graphs.packages", ".[]")
    } else {
        ("graphs", ".packages[]")
    }
}

fn measure(name: &str, scenario: Option<&Scenario>, metrics: &mut Metrics) -> Graph {
    let root = if name == "standard-members" {
        let root = fixture("standard");
        let config = root.join(".bloomery/config.toml");
        let original = fs::read_to_string(&config).unwrap();
        fs::write(config, format!("{original}\n[build]\nunify = false\n")).unwrap();
        root
    } else {
        fixture(name)
    };
    if let Some(s) = scenario {
        match s.mutation {
            "readme" => fs::write(root.join("README.md"), "Unselected prose").unwrap(),
            "source-nonce" => edit(&root, s, "fixed"),
            "registry-version" | "member-add" => {
                let patch = env::current_dir()
                    .unwrap()
                    .join(format!("benchmarks/quick/{}.patch", s.mutation));
                run(Command::new("patch")
                    .current_dir(&root)
                    .args(["-p1", "-F0", "-i"])
                    .arg(patch));
            }
            other => panic!("unknown mutation {other}"),
        }
    }
    let stats = env::temp_dir().join("stats.json");
    let json = env::temp_dir().join("graphs.json");
    let (attribute, packages_selector) = graph_selection(scenario.is_some());
    let output = run(nix("nix-instantiate", &env::current_dir().unwrap(), &root)
        .args([
            "--eval",
            "--read-write-mode",
            "--strict",
            "--json",
            "-A",
            attribute,
        ])
        .env("NIX_SHOW_STATS", "1")
        .env("NIX_SHOW_STATS_PATH", &stats));
    fs::write(&json, output).unwrap();
    let packages = closure(&json, packages_selector);
    if scenario.is_none() {
        let thunks = run(Command::new("jq").args(["-er", ".nrThunks"]).arg(stats));
        metrics.insert(format!("{name}.thunks"), thunks.trim().parse().unwrap());
        metrics.insert(format!("{name}.checks"), closure(&json, ".checks[]").len());
        metrics.insert(format!("{name}.packages"), packages.len());
    }
    fs::remove_dir_all(root).unwrap();
    packages
}

fn compare(metrics: &Metrics, budgets: &str) -> Result<(), String> {
    let mut failures = Vec::new();
    let mut remaining = metrics.clone();
    for line in budgets.lines() {
        let mut fields = line.split_whitespace();
        let key = fields.next().unwrap();
        let budget: usize = fields.next().unwrap().parse().unwrap();
        let percent: usize = fields.next().unwrap().parse().unwrap();
        let Some(actual) = remaining.remove(key) else {
            failures.push(format!("{key} has a duplicate or obsolete budget"));
            continue;
        };
        if actual > budget + budget * percent / 100 {
            failures.push(format!(
                "{key} measured {actual}, budget {budget} + {percent}%"
            ));
        }
    }
    for (key, actual) in remaining {
        failures.push(format!("{key} measured {actual}, missing budget"));
    }
    if failures.is_empty() {
        Ok(())
    } else {
        failures.push("Review changes, update accepted values in benchmarks/quick/budgets.tsv and rerun nix run .#bloomery:dev -- check --check '*:benchmarks:quick'".into());
        Err(failures.join("\n"))
    }
}

fn check(scenarios: &[Scenario]) {
    let mut metrics = Metrics::new();
    let base = measure("simple", None, &mut metrics);
    let readme = Scenario {
        id: "readme",
        mutation: "readme",
        target: "README.md",
    };
    assert_eq!(
        base,
        measure("simple", Some(&readme), &mut metrics),
        "README changed the package graph"
    );
    measure("standard", None, &mut metrics);
    measure("standard-members", None, &mut metrics);
    for s in scenarios.iter().filter(|s| s.mutation != "none") {
        let graph = measure("simple", Some(s), &mut metrics);
        let changed = graph.difference(&base).count();
        assert!(changed > 0, "{} had no effect", s.id);
        metrics.insert(format!("simple.{}.new-drvs", s.id), changed);
    }
    for (key, count) in &metrics {
        eprintln!("{key} {count}");
        println!("{key}\t{count}");
    }
    let budgets = fs::read_to_string("benchmarks/quick/budgets.tsv").unwrap();
    if let Err(msg) = compare(&metrics, &budgets) {
        eprintln!("{msg}");
        std::process::exit(1);
    }
}

fn median(mut xs: Vec<f64>) -> f64 {
    xs.sort_by(f64::total_cmp);
    xs[xs.len() / 2]
}

fn summary(xs: Vec<f64>) -> (f64, f64) {
    let mid = median(xs.clone());
    (mid, median(xs.iter().map(|x| (x - mid).abs()).collect()))
}

fn sample(mut build: impl FnMut(usize, usize) -> f64) -> String {
    let mut times = [vec![], vec![]];
    for round in 0..=3 {
        for (side, row) in times.iter_mut().enumerate() {
            let elapsed = build(side, round);
            if round > 0 {
                row.push(elapsed)
            }
        }
    }
    let [(a, da), (b, db)] = times.map(summary);
    format!(
        "{a:.3} ± {da:.3}    {b:.3} ± {db:.3}    {:+.1}%",
        100.0 * (b / a - 1.0)
    )
}

fn timed(scenarios: &[Scenario]) {
    let rev = env::args().nth(4).expect("pass a baseline Git revision");
    let commit = run(Command::new("git").args([
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{rev}^{{commit}}"),
    ]));
    let tmp = env::temp_dir();
    let archive = tmp.join("baseline.tar");
    run(Command::new("git")
        .args(["archive", "-o"])
        .arg(&archive)
        .args([commit.trim(), "lib"]));
    run(Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(&tmp));
    let sources = [tmp.clone(), env::current_dir().unwrap()];
    println!(
        "simple app, median ± MAD (seconds)    baseline {}    working tree    change",
        commit.trim()
    );
    for s in scenarios
        .iter()
        .filter(|s| matches!(s.mutation, "none" | "source-nonce"))
    {
        let root = fixture("simple");
        let result = sample(|side, round| {
            if s.mutation == "source-nonce" {
                edit(&root, s, &format!("{}-{side}-{round}", tmp.display()));
            }
            let mut cmd = nix("nix-build", &sources[side], &root);
            cmd.args(["--no-out-link", "-A", "app"]);
            if round > 0 {
                cmd.args(["--option", "substitute", "false"]);
            }
            let start = Instant::now();
            run(&mut cmd);
            start.elapsed().as_secs_f64()
        });
        println!("{:<26} {result}", s.id);
        fs::remove_dir_all(root).unwrap();
    }
}

fn main() {
    let data = fs::read_to_string(env::args().nth(2).unwrap()).unwrap();
    let scenarios: Vec<_> = data
        .lines()
        .map(|line| {
            let mut f = line.split_whitespace();
            Scenario {
                id: f.next().unwrap(),
                mutation: f.next().unwrap(),
                target: f.next().unwrap(),
            }
        })
        .collect();
    match env::args().nth(3).as_deref() {
        Some("check") => check(&scenarios),
        Some("timed") => timed(&scenarios),
        _ => unreachable!(),
    }
}

#[test]
fn only_baselines_request_checks() {
    assert_eq!(graph_selection(false), ("graphs", ".packages[]"));
    assert_eq!(graph_selection(true), ("graphs.packages", ".[]"));
}

#[test]
fn tolerance_and_diagnostics() {
    let metrics = Metrics::from([("simple.thunks".into(), 105)]);
    assert!(compare(&metrics, "simple.thunks 100 5").is_ok());
    let msg = compare(&metrics, "simple.thunks 100 4").unwrap_err();
    assert!(msg.contains("simple.thunks measured 105, budget 100 + 4%"));
    assert!(msg.contains("benchmarks/quick/budgets.tsv"));
    assert!(compare(&metrics, "").is_err());
    assert!(compare(&metrics, "simple.thunks 105 0\nsimple.thunks 105 0").is_err());
}
#[test]
fn interleaved_pairs_exclude_warmups() {
    let mut order = Vec::new();
    let report = sample(|side, round| {
        order.push((side, round));
        [99., 1., 2., 10.][round] * (side + 1) as f64
    });
    assert_eq!(
        order,
        [
            (0, 0),
            (1, 0),
            (0, 1),
            (1, 1),
            (0, 2),
            (1, 2),
            (0, 3),
            (1, 3)
        ]
    );
    assert_eq!(report, "2.000 ± 1.000    4.000 ± 2.000    +100.0%");
}
