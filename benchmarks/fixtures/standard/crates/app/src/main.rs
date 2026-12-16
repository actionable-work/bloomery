use clap::Parser;

#[derive(Parser)]
struct Args {
    /// Name to greet.
    #[arg(long, default_value = "bench")]
    name: String,
}

fn main() {
    assert_eq!(build::BUILD_SCRIPT, Some("1"));
    let args = Args::parse();
    let _router = server::router();
    println!(
        "{} {} {}",
        args.name,
        shared::label(leaf::answer()),
        leaf::answer()
    );
}
