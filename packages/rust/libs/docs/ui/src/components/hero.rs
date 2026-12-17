use topcoat::{
    Result,
    view::{View, component, view},
};

#[component]
pub async fn hero_banner() -> Result<impl View> {
    Ok(view! {
        <div class="hero-container" id="overview">
            <div class="hero-glow-1"></div>
            <div class="hero-glow-2"></div>

            <h1 class="hero-title">
                "Fast, Hermetic Rust Builds with Nix"
            </h1>

            <p class="hero-description">
                "Bloomery transforms standard "
                <code>"Cargo.lock"</code>
                " dependencies into isolated, reproducible derivation trees—delivering instant CI layer caching, fine-grained vendor hashing, and zero-drift cross-compilation without boilerplate generation."
            </p>

            <div class="hero-actions">
                <a href="/docs/quickstart" class="btn-primary">
                    <span aria-hidden="true" style="font-size: 18px;">"›_"</span>
                    <span>"Get Started"</span>
                </a>
                <a href="/benchmarks" class="btn-secondary">
                    <span aria-hidden="true" style="font-size: 18px;">"↗"</span>
                    <span>"Benchmarks"</span>
                </a>
                <button class="copy-cmd-pill" id="copy-nix-eval" data-copy="nix flake check" title="Copy CLI check command">
                    <span style="font-size: 16px; color: var(--secondary);">"Copy"</span>
                    <code>"nix flake check"</code>
                </button>
            </div>
        </div>
    })
}
