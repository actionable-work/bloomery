# Static validation pipeline

The specification static branch retains ordered passes so each check operates
on a known model.
The independent Nix branch runs concurrently; see [execution](execution.md).
`static:structure` covers passes 1–3, and `static:traceability` covers passes 4–5:

Specification static validation requires specification management and
`checks.specifications.enable = true`. Specification management is enabled when
auto-detected from the specification tree or explicitly configured
(`specs.enable = true`). When either gate is off, `static:structure` and
`static:traceability` are absent from the catalog and no specification workspace
or evidence pass runs. The
Write-mode formatting, the native no-write formatter check, enabled
code health, enabled Clippy suppression and unused dependency policies, and
Nix checks are unaffected. Health and the policy checks are independent static branches without
requirement-model prerequisites; see
[code health](code-health.md). Health can request source ingestion while evidence
scanning is disabled, without producing specification references.

1. **Configuration ingestion** — require and parse `.bloomery/config.toml`,
   resolve roots, and validate scanner settings. A missing or invalid file is a
   `ConfigurationError` that stops the pipeline.
2. **Workspace and frontmatter** — discover area and feature directories,
   require their READMEs and non-empty `requirements/` directories, and compare
   frontmatter IDs with directory names.
3. **Requirement and design linkage** — parse grouped TOML records, validate
   EARS fields and IDs, enforce uniqueness, and resolve design files and
   anchors.
4. **Static evidence extraction** — run enabled Rust, Playwright, and Nix
   scanners and merge their references.
5. **Relational verification** — compare declared requirements and discovered
   references, including the per-requirement validating-site limit in
   [specification granularity](spec-granularity.md).
   [Test breadth](test-breadth.md) independently bounds the number of requirement
   IDs associated with each validating site.
6. **Diagnostic retention** — retain all deterministic diagnostics, then produce
   the bounded [failure summary](diagnostics.md) and overall runner exit code.

Let:

```text
S        = all declared requirements
S_auto   = requirements with manual = false
S_manual = requirements with manual = true
T        = all unique statically discovered IDs
```

The relational invariants are:

```text
T ∖ S         = ∅   no test references an unknown requirement
T ∩ S_manual  = ∅   manual requirements have no automated references
S_auto ∖ T    = ∅   every automated requirement has evidence
```

Each automated requirement also has at most
`checks.specifications.maxTestsPerRequirement` distinct authored validating
sites. Unlike ID set validation, this rule retains test-site ownership before
deduplication.

The workspace pass requires every feature to provide architecture documents and
at least one grouped requirement file before the requirement and relational
passes run.

## Nix workspaces

Without a Cargo manifest the check pipeline retains formatting, specification
validation, general static checks and Nix derivations. Rust-only checks are absent.
The first root Cargo.toml activates configured Rust checks. Reject non-root
`build.cargoToml` paths during check selection.
