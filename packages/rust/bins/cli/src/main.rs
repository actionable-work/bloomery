#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> std::process::ExitCode {
    bloomery_cli_app::run(env!("CARGO_PKG_VERSION"))
}
