use std::{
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
        Some("timed") => timed(&scenarios),
        _ => unreachable!(),
    }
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
