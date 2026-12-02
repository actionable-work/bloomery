# Bloomery benchmark current state

- Run: 2026-11-25T02:36:08.858450+00:00
- Kernel: 6.18.47
- CPU: AMD RYZEN AI MAX+ 395 w/ Radeon 8060S
- Cores: 16 physical / 32 logical
- Memory: 62.6 GiB
- Target system: x86_64-linux
- nixpkgs: d5cc6833999746cffdfe0598f7bc801a57b887a9
- Rust: rustc 1.99.1
- bloomery inputs: repository 5abb2a63ab99
- cargo2nix inputs: cargo2nix a709c74619e1, rust-overlay 5aa410a1df0e
- crane inputs: crane 47b6b27ed9a3
- crate2nix inputs: crate2nix 1cb60331b14f
- naersk inputs: naersk 9aa07bb0256d
- Modes: idiomatic, equivalent
- max-jobs: 32
- cores: 32

## Process

Each timed run follows the same loop:

1. Seed: build the baseline package and checks once per mode/fixture/builder (untimed).
2. Prepare: restore the baseline, apply the mode and the scenario mutation,
   regenerate locks and generated Nix, and delete changed outputs from the
   store (untimed).
3. Measure: run the builder's package build or full flake check (timed).
4. Repeat: `--warmup` warmups and `--runs` measured runs per builder/scenario.

Scenarios cover no change, one member's source, a shared internal
dependency, an external registry dependency, and a new workspace member.
`build` times the default package; `check` times the builder's check suite.

Comparison modes:

- `idiomatic`: Each builder configured with its documented project pattern.
- `equivalent`: Every builder compiled with Cargo's release flags, the stdenv linker, and a matched check scope.

Fixture groups:

- `simple`: Single binary and one library with a single registry dependency.
- `standard`: Workspace with axum and clap dependencies across several members.

## Test cases

Each scenario runs against every fixture group in every mode. `build`
times the default package; `check` times the builder's check suite.

| Scenario | Variants | Description |
| --- | --- | --- |
| member-add | build | Add a workspace member and wire it into the default binary. |
| member-dependency-source | build, check | Edit an internal dependency consumed by several members. |
| member-source | build, check | Edit the default binary's source. |
| no-change | build, check | Unmodified workspace build. |
| registry-dependency | build, check | Change the workspace itoa version; itoa's registry dependents rebuild too. |
| test-source | build, check | Edit an integration test that no package depends on. |
| transitive-dependency | build, check | Re-version clap_lex, a transitive registry crate reached only through clap, in Cargo.lock only. |

## Mode: idiomatic

Each builder configured with its documented project pattern.

### Feature matrix

What each tool's `check` variant covers in this mode:

| Tool | Package | Tests | Clippy | Docs | Doctests | Granularity |
| --- | --- | --- | --- | --- | --- | --- |
| bloomery | yes | yes | yes | yes | yes | per-crate |
| cargo2nix | yes | yes | no | no | no | per-crate |
| crane | yes | yes | yes | yes | no | workspace |
| crate2nix | yes | yes | no | no | no | per-crate |
| naersk | yes | yes | yes | no | yes | workspace |
| rustPlatform | yes | yes | no | no | yes | workspace |

`per-crate` tools expose a separate derivation for each workspace crate;
`workspace` tools build the whole workspace in one derivation.

### Compiler settings

| Tool | Linker | Codegen units | Test binaries | Toolchain |
| --- | --- | --- | --- | --- |
| bloomery | lld | 16 | opt-level 0 | nixpkgs |
| cargo2nix | stdenv cc | 16 | release | rust-overlay |
| crane | stdenv cc | 16 | release | nixpkgs |
| crate2nix | stdenv cc | 1 | release | nixpkgs |
| naersk | stdenv cc | 16 | release | nixpkgs |
| rustPlatform | stdenv cc | 16 | release | nixpkgs |

Recorded gaps:

- Each builder runs the checks its own documentation recommends, so check scopes differ.
- Bloomery also runs its treefmt and lock-consistency checks.
- cargo2nix runs no clippy, docs, or doctests.
- crane runs no doctests.
- crate2nix runs no clippy, docs, or doctests.
- naersk runs no docs.
- rustPlatform runs no clippy or docs.
- rustPlatform's package build also runs the workspace tests, following the nixpkgs default.

### Summary

Values are the ratio of means to Bloomery (lower is faster); Bloomery's
absolute mean is shown in seconds. `~` marks a ratio whose means differ by
less than the larger standard deviation. `*` marks a `check` suite without
clippy or docs.

#### simple

Single binary and one library with a single registry dependency.

Check coverage in the `check` variant: `bloomery` (test, clippy, doc, doctest); `cargo2nix` (test); `crane` (test, clippy, doc); `crate2nix` (test); `naersk` (test, clippy, doctest); `rustPlatform` (test, doctest).

| Scenario | Bloomery (s) | cargo2nix | crane | crate2nix | naersk | rustPlatform |
| --- | --- | --- | --- | --- | --- | --- |
| member-add.build | 1.434 | 1.68x | 1.34x | 0.92x | 1.05x | ~1.06x |
| member-dependency-source.build | 1.494 | 1.64x | 0.79x | 0.86x | 0.75x | ~0.98x |
| member-dependency-source.check | 1.998 | 1.31x* | 0.58x | 0.92x* | 0.55x* | 0.73x* |
| member-source.build | 1.252 | 1.95x | ~0.92x | 0.84x | ~0.90x | 1.16x |
| member-source.check | 1.646 | 1.58x* | 0.74x | 0.91x* | 0.65x* | 0.88x* |
| no-change.build | 0.194 | ~1.10x | ~1.02x | ~1.10x | ~0.92x | ~0.95x |
| no-change.check | 0.186 | ~1.12x* | ~1.05x | ~1.01x* | ~1.03x* | ~1.03x* |
| registry-dependency.build | 1.037 | 2.39x | 1.40x | 1.07x | ~0.98x | ~0.96x |
| registry-dependency.check | 1.105 | 2.23x* | 1.35x | 1.20x* | 1.10x* | ~0.93x* |
| test-source.build | 0.947 | 2.57x | 1.24x | 1.36x | 1.18x | 1.53x |
| test-source.check | 1.886 | 1.38x* | 0.64x | ~0.95x* | 0.56x* | 0.77x* |

#### standard

Workspace with axum and clap dependencies across several members.

Check coverage in the `check` variant: `bloomery` (test, clippy, doc, doctest); `cargo2nix` (test); `crane` (test, clippy, doc); `crate2nix` (test); `naersk` (test, clippy, doctest); `rustPlatform` (test, doctest).

| Scenario | Bloomery (s) | cargo2nix | crane | crate2nix | naersk | rustPlatform |
| --- | --- | --- | --- | --- | --- | --- |
| member-add.build | 1.979 | 2.52x | 7.61x | ~0.98x | 5.09x | 5.17x |
| member-dependency-source.build | 3.353 | 1.48x | 0.65x | 0.91x | 0.59x | 3.01x |
| member-dependency-source.check | 3.934 | 1.26x* | 0.61x | 0.89x* | 0.57x* | 2.58x* |
| member-source.build | 1.940 | 2.55x | 1.14x | 0.93x | ~1.05x | 5.22x |
| member-source.check | 2.233 | 2.21x* | 1.10x | ~0.97x* | ~0.98x* | 4.51x* |
| no-change.build | 0.181 | ~1.13x | ~0.99x | ~1.04x | ~1.15x | ~0.97x |
| no-change.check | 0.262 | ~0.81x* | ~0.73x | ~0.72x* | ~0.82x* | ~0.71x* |
| registry-dependency.build | 9.813 | 1.15x | 1.48x | 0.97x | ~1.01x | ~0.99x |
| registry-dependency.check | 9.494 | 1.16x* | 1.54x | 1.03x* | 1.31x* | 1.03x* |
| test-source.build | 0.921 | 5.37x | 2.39x | 3.32x | 2.17x | 11.07x |
| test-source.check | 1.940 | 2.55x* | 1.21x | 1.84x* | ~1.08x* | 5.23x* |
| transitive-dependency.build | 4.521 | 1.25x | 3.21x | 1.63x | 2.19x | 2.16x |
| transitive-dependency.check | 4.461 | 1.28x* | 3.28x | 1.69x* | 2.78x* | 2.20x* |

### Details

#### simple

| Builder | Scenario | Runs | Mean (s) | Median (s) | Stddev (s) | Min (s) | Max (s) | Ratio to Bloomery |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| bloomery | member-add.build | 10 | 1.434 | 1.439 | 0.029 | 1.388 | 1.469 | 1.00x |
| cargo2nix | member-add.build | 10 | 2.402 | 2.380 | 0.067 | 2.328 | 2.544 | 1.68x |
| crane | member-add.build | 10 | 1.920 | 1.902 | 0.087 | 1.829 | 2.032 | 1.34x |
| crate2nix | member-add.build | 10 | 1.318 | 1.319 | 0.084 | 1.213 | 1.490 | 0.92x |
| naersk | member-add.build | 10 | 1.500 | 1.502 | 0.023 | 1.465 | 1.545 | 1.05x |
| rustPlatform | member-add.build | 10 | 1.523 | 1.457 | 0.106 | 1.423 | 1.695 | ~1.06x |
| bloomery | member-dependency-source.build | 10 | 1.494 | 1.469 | 0.087 | 1.452 | 1.739 | 1.00x |
| cargo2nix | member-dependency-source.build | 10 | 2.456 | 2.464 | 0.039 | 2.401 | 2.512 | 1.64x |
| crane | member-dependency-source.build | 10 | 1.185 | 1.170 | 0.049 | 1.133 | 1.275 | 0.79x |
| crate2nix | member-dependency-source.build | 10 | 1.284 | 1.284 | 0.024 | 1.238 | 1.314 | 0.86x |
| naersk | member-dependency-source.build | 10 | 1.124 | 1.094 | 0.087 | 1.039 | 1.285 | 0.75x |
| rustPlatform | member-dependency-source.build | 10 | 1.459 | 1.456 | 0.044 | 1.406 | 1.548 | ~0.98x |
| bloomery | member-dependency-source.check | 10 | 1.998 | 1.974 | 0.087 | 1.932 | 2.234 | 1.00x |
| cargo2nix | member-dependency-source.check | 10 | 2.610 | 2.564 | 0.092 | 2.541 | 2.776 | 1.31x* |
| crane | member-dependency-source.check | 10 | 1.164 | 1.132 | 0.088 | 1.101 | 1.374 | 0.58x |
| crate2nix | member-dependency-source.check | 10 | 1.839 | 1.873 | 0.127 | 1.657 | 1.967 | 0.92x* |
| naersk | member-dependency-source.check | 10 | 1.107 | 1.077 | 0.086 | 1.022 | 1.273 | 0.55x* |
| rustPlatform | member-dependency-source.check | 10 | 1.450 | 1.440 | 0.054 | 1.385 | 1.514 | 0.73x* |
| bloomery | member-source.build | 10 | 1.252 | 1.200 | 0.105 | 1.173 | 1.462 | 1.00x |
| cargo2nix | member-source.build | 10 | 2.443 | 2.433 | 0.035 | 2.391 | 2.516 | 1.95x |
| crane | member-source.build | 10 | 1.154 | 1.127 | 0.070 | 1.104 | 1.303 | ~0.92x |
| crate2nix | member-source.build | 10 | 1.053 | 1.029 | 0.075 | 1.012 | 1.264 | 0.84x |
| naersk | member-source.build | 10 | 1.129 | 1.072 | 0.125 | 1.055 | 1.389 | ~0.90x |
| rustPlatform | member-source.build | 10 | 1.448 | 1.444 | 0.046 | 1.394 | 1.516 | 1.16x |
| bloomery | member-source.check | 10 | 1.646 | 1.595 | 0.119 | 1.545 | 1.906 | 1.00x |
| cargo2nix | member-source.check | 10 | 2.603 | 2.578 | 0.073 | 2.533 | 2.731 | 1.58x* |
| crane | member-source.check | 10 | 1.215 | 1.161 | 0.105 | 1.116 | 1.417 | 0.74x |
| crate2nix | member-source.check | 10 | 1.497 | 1.477 | 0.077 | 1.444 | 1.710 | 0.91x* |
| naersk | member-source.check | 10 | 1.069 | 1.048 | 0.073 | 1.023 | 1.274 | 0.65x* |
| rustPlatform | member-source.check | 10 | 1.453 | 1.453 | 0.023 | 1.414 | 1.494 | 0.88x* |
| bloomery | no-change.build | 10 | 0.194 | 0.156 | 0.083 | 0.144 | 0.373 | 1.00x |
| cargo2nix | no-change.build | 10 | 0.213 | 0.160 | 0.099 | 0.141 | 0.371 | ~1.10x |
| crane | no-change.build | 10 | 0.198 | 0.154 | 0.086 | 0.142 | 0.357 | ~1.02x |
| crate2nix | no-change.build | 10 | 0.213 | 0.150 | 0.107 | 0.140 | 0.380 | ~1.10x |
| naersk | no-change.build | 10 | 0.179 | 0.157 | 0.066 | 0.144 | 0.359 | ~0.92x |
| rustPlatform | no-change.build | 10 | 0.183 | 0.158 | 0.061 | 0.145 | 0.332 | ~0.95x |
| bloomery | no-change.check | 10 | 0.186 | 0.168 | 0.050 | 0.155 | 0.308 | 1.00x |
| cargo2nix | no-change.check | 10 | 0.209 | 0.166 | 0.080 | 0.152 | 0.362 | ~1.12x* |
| crane | no-change.check | 10 | 0.196 | 0.162 | 0.070 | 0.148 | 0.333 | ~1.05x |
| crate2nix | no-change.check | 10 | 0.188 | 0.161 | 0.059 | 0.153 | 0.300 | ~1.01x* |
| naersk | no-change.check | 10 | 0.192 | 0.161 | 0.070 | 0.147 | 0.327 | ~1.03x* |
| rustPlatform | no-change.check | 10 | 0.193 | 0.159 | 0.075 | 0.142 | 0.342 | ~1.03x* |
| bloomery | registry-dependency.build | 10 | 1.037 | 1.036 | 0.041 | 0.982 | 1.092 | 1.00x |
| cargo2nix | registry-dependency.build | 10 | 2.480 | 2.478 | 0.050 | 2.402 | 2.556 | 2.39x |
| crane | registry-dependency.build | 10 | 1.451 | 1.460 | 0.052 | 1.388 | 1.514 | 1.40x |
| crate2nix | registry-dependency.build | 10 | 1.114 | 1.093 | 0.070 | 1.053 | 1.295 | 1.07x |
| naersk | registry-dependency.build | 10 | 1.015 | 1.010 | 0.022 | 0.984 | 1.043 | ~0.98x |
| rustPlatform | registry-dependency.build | 10 | 0.999 | 1.000 | 0.015 | 0.975 | 1.017 | ~0.96x |
| bloomery | registry-dependency.check | 10 | 1.105 | 1.119 | 0.046 | 1.019 | 1.153 | 1.00x |
| cargo2nix | registry-dependency.check | 10 | 2.459 | 2.449 | 0.039 | 2.408 | 2.526 | 2.23x* |
| crane | registry-dependency.check | 10 | 1.490 | 1.490 | 0.016 | 1.463 | 1.508 | 1.35x |
| crate2nix | registry-dependency.check | 10 | 1.329 | 1.306 | 0.116 | 1.200 | 1.488 | 1.20x* |
| naersk | registry-dependency.check | 10 | 1.211 | 1.149 | 0.105 | 1.126 | 1.392 | 1.10x* |
| rustPlatform | registry-dependency.check | 10 | 1.032 | 1.006 | 0.089 | 0.966 | 1.276 | ~0.93x* |
| bloomery | test-source.build | 10 | 0.947 | 0.954 | 0.011 | 0.931 | 0.956 | 1.00x |
| cargo2nix | test-source.build | 10 | 2.433 | 2.427 | 0.033 | 2.383 | 2.481 | 2.57x |
| crane | test-source.build | 10 | 1.171 | 1.131 | 0.119 | 1.084 | 1.432 | 1.24x |
| crate2nix | test-source.build | 10 | 1.285 | 1.292 | 0.023 | 1.255 | 1.310 | 1.36x |
| naersk | test-source.build | 10 | 1.118 | 1.092 | 0.085 | 1.036 | 1.293 | 1.18x |
| rustPlatform | test-source.build | 10 | 1.449 | 1.448 | 0.041 | 1.392 | 1.519 | 1.53x |
| bloomery | test-source.check | 10 | 1.886 | 1.939 | 0.133 | 1.630 | 2.007 | 1.00x |
| cargo2nix | test-source.check | 10 | 2.611 | 2.591 | 0.071 | 2.542 | 2.765 | 1.38x* |
| crane | test-source.check | 10 | 1.198 | 1.136 | 0.113 | 1.115 | 1.423 | 0.64x |
| crate2nix | test-source.check | 10 | 1.789 | 1.779 | 0.117 | 1.662 | 1.957 | ~0.95x* |
| naersk | test-source.check | 10 | 1.056 | 1.029 | 0.073 | 1.018 | 1.260 | 0.56x* |
| rustPlatform | test-source.check | 10 | 1.447 | 1.442 | 0.040 | 1.389 | 1.508 | 0.77x* |

#### standard

| Builder | Scenario | Runs | Mean (s) | Median (s) | Stddev (s) | Min (s) | Max (s) | Ratio to Bloomery |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| bloomery | member-add.build | 10 | 1.979 | 1.971 | 0.043 | 1.909 | 2.069 | 1.00x |
| cargo2nix | member-add.build | 10 | 4.981 | 4.991 | 0.055 | 4.880 | 5.033 | 2.52x |
| crane | member-add.build | 10 | 15.066 | 15.028 | 0.157 | 14.832 | 15.292 | 7.61x |
| crate2nix | member-add.build | 10 | 1.946 | 1.946 | 0.082 | 1.859 | 2.027 | ~0.98x |
| naersk | member-add.build | 10 | 10.071 | 10.036 | 0.101 | 9.941 | 10.308 | 5.09x |
| rustPlatform | member-add.build | 10 | 10.222 | 10.159 | 0.147 | 10.088 | 10.529 | 5.17x |
| bloomery | member-dependency-source.build | 10 | 3.353 | 3.313 | 0.086 | 3.249 | 3.506 | 1.00x |
| cargo2nix | member-dependency-source.build | 10 | 4.955 | 4.922 | 0.077 | 4.876 | 5.083 | 1.48x |
| crane | member-dependency-source.build | 10 | 2.194 | 2.123 | 0.123 | 2.088 | 2.407 | 0.65x |
| crate2nix | member-dependency-source.build | 10 | 3.053 | 3.031 | 0.083 | 2.973 | 3.262 | 0.91x |
| naersk | member-dependency-source.build | 10 | 1.992 | 1.966 | 0.059 | 1.944 | 2.131 | 0.59x |
| rustPlatform | member-dependency-source.build | 10 | 10.096 | 10.079 | 0.111 | 9.990 | 10.387 | 3.01x |
| bloomery | member-dependency-source.check | 10 | 3.934 | 3.945 | 0.069 | 3.772 | 4.015 | 1.00x |
| cargo2nix | member-dependency-source.check | 10 | 4.947 | 4.949 | 0.013 | 4.920 | 4.964 | 1.26x* |
| crane | member-dependency-source.check | 10 | 2.416 | 2.371 | 0.209 | 2.228 | 2.957 | 0.61x |
| crate2nix | member-dependency-source.check | 10 | 3.515 | 3.502 | 0.062 | 3.448 | 3.675 | 0.89x* |
| naersk | member-dependency-source.check | 10 | 2.259 | 2.032 | 0.530 | 1.958 | 3.450 | 0.57x* |
| rustPlatform | member-dependency-source.check | 10 | 10.135 | 10.084 | 0.157 | 9.981 | 10.524 | 2.58x* |
| bloomery | member-source.build | 10 | 1.940 | 1.942 | 0.013 | 1.919 | 1.955 | 1.00x |
| cargo2nix | member-source.build | 10 | 4.953 | 4.953 | 0.060 | 4.860 | 5.068 | 2.55x |
| crane | member-source.build | 10 | 2.203 | 2.133 | 0.132 | 2.091 | 2.423 | 1.14x |
| crate2nix | member-source.build | 10 | 1.802 | 1.796 | 0.117 | 1.659 | 1.947 | 0.93x |
| naersk | member-source.build | 10 | 2.037 | 1.967 | 0.202 | 1.919 | 2.598 | ~1.05x |
| rustPlatform | member-source.build | 10 | 10.122 | 10.096 | 0.137 | 9.956 | 10.361 | 5.22x |
| bloomery | member-source.check | 10 | 2.233 | 2.186 | 0.110 | 2.123 | 2.440 | 1.00x |
| cargo2nix | member-source.check | 10 | 4.942 | 4.949 | 0.026 | 4.883 | 4.978 | 2.21x* |
| crane | member-source.check | 10 | 2.447 | 2.392 | 0.213 | 2.214 | 2.801 | 1.10x |
| crate2nix | member-source.check | 10 | 2.158 | 2.111 | 0.109 | 2.080 | 2.394 | ~0.97x* |
| naersk | member-source.check | 10 | 2.180 | 2.045 | 0.360 | 1.943 | 3.034 | ~0.98x* |
| rustPlatform | member-source.check | 10 | 10.081 | 10.069 | 0.092 | 9.984 | 10.294 | 4.51x* |
| bloomery | no-change.build | 10 | 0.181 | 0.152 | 0.066 | 0.138 | 0.330 | 1.00x |
| cargo2nix | no-change.build | 10 | 0.205 | 0.160 | 0.081 | 0.144 | 0.349 | ~1.13x |
| crane | no-change.build | 10 | 0.179 | 0.156 | 0.062 | 0.144 | 0.346 | ~0.99x |
| crate2nix | no-change.build | 10 | 0.188 | 0.152 | 0.078 | 0.142 | 0.349 | ~1.04x |
| naersk | no-change.build | 10 | 0.208 | 0.161 | 0.088 | 0.146 | 0.348 | ~1.15x |
| rustPlatform | no-change.build | 10 | 0.175 | 0.152 | 0.060 | 0.145 | 0.339 | ~0.97x |
| bloomery | no-change.check | 10 | 0.262 | 0.199 | 0.109 | 0.187 | 0.441 | 1.00x |
| cargo2nix | no-change.check | 10 | 0.211 | 0.158 | 0.089 | 0.149 | 0.358 | ~0.81x* |
| crane | no-change.check | 10 | 0.192 | 0.164 | 0.063 | 0.152 | 0.330 | ~0.73x |
| crate2nix | no-change.check | 10 | 0.190 | 0.160 | 0.068 | 0.149 | 0.325 | ~0.72x* |
| naersk | no-change.check | 10 | 0.214 | 0.163 | 0.092 | 0.151 | 0.400 | ~0.82x* |
| rustPlatform | no-change.check | 10 | 0.186 | 0.150 | 0.081 | 0.143 | 0.346 | ~0.71x* |
| bloomery | registry-dependency.build | 10 | 9.813 | 9.836 | 0.148 | 9.562 | 10.020 | 1.00x |
| cargo2nix | registry-dependency.build | 10 | 11.322 | 11.420 | 0.169 | 11.089 | 11.483 | 1.15x |
| crane | registry-dependency.build | 10 | 14.513 | 14.503 | 0.108 | 14.388 | 14.787 | 1.48x |
| crate2nix | registry-dependency.build | 10 | 9.535 | 9.504 | 0.132 | 9.421 | 9.901 | 0.97x |
| naersk | registry-dependency.build | 10 | 9.921 | 9.884 | 0.095 | 9.810 | 10.118 | ~1.01x |
| rustPlatform | registry-dependency.build | 10 | 9.754 | 9.750 | 0.084 | 9.655 | 9.893 | ~0.99x |
| bloomery | registry-dependency.check | 10 | 9.494 | 9.508 | 0.082 | 9.352 | 9.589 | 1.00x |
| cargo2nix | registry-dependency.check | 10 | 11.047 | 11.031 | 0.102 | 10.896 | 11.246 | 1.16x* |
| crane | registry-dependency.check | 10 | 14.625 | 14.638 | 0.092 | 14.446 | 14.800 | 1.54x |
| crate2nix | registry-dependency.check | 10 | 9.770 | 9.716 | 0.136 | 9.607 | 10.023 | 1.03x* |
| naersk | registry-dependency.check | 10 | 12.442 | 12.448 | 0.231 | 12.120 | 12.796 | 1.31x* |
| rustPlatform | registry-dependency.check | 10 | 9.768 | 9.786 | 0.050 | 9.671 | 9.827 | 1.03x* |
| bloomery | test-source.build | 10 | 0.921 | 0.924 | 0.028 | 0.879 | 0.953 | 1.00x |
| cargo2nix | test-source.build | 10 | 4.948 | 4.946 | 0.036 | 4.885 | 5.008 | 5.37x |
| crane | test-source.build | 10 | 2.203 | 2.122 | 0.159 | 2.079 | 2.473 | 2.39x |
| crate2nix | test-source.build | 10 | 3.060 | 3.030 | 0.086 | 2.999 | 3.282 | 3.32x |
| naersk | test-source.build | 10 | 2.000 | 1.981 | 0.088 | 1.919 | 2.235 | 2.17x |
| rustPlatform | test-source.build | 10 | 10.195 | 10.178 | 0.088 | 10.065 | 10.345 | 11.07x |
| bloomery | test-source.check | 10 | 1.940 | 1.938 | 0.022 | 1.905 | 1.985 | 1.00x |
| cargo2nix | test-source.check | 10 | 4.946 | 4.947 | 0.006 | 4.936 | 4.954 | 2.55x* |
| crane | test-source.check | 10 | 2.346 | 2.309 | 0.190 | 2.170 | 2.786 | 1.21x |
| crate2nix | test-source.check | 10 | 3.562 | 3.527 | 0.105 | 3.473 | 3.756 | 1.84x* |
| naersk | test-source.check | 10 | 2.094 | 2.022 | 0.158 | 1.980 | 2.507 | ~1.08x* |
| rustPlatform | test-source.check | 10 | 10.145 | 10.132 | 0.103 | 10.033 | 10.375 | 5.23x* |
| bloomery | transitive-dependency.build | 10 | 4.521 | 4.517 | 0.053 | 4.448 | 4.618 | 1.00x |
| cargo2nix | transitive-dependency.build | 10 | 5.643 | 5.611 | 0.122 | 5.512 | 5.894 | 1.25x |
| crane | transitive-dependency.build | 10 | 14.511 | 14.496 | 0.053 | 14.425 | 14.619 | 3.21x |
| crate2nix | transitive-dependency.build | 10 | 7.378 | 7.434 | 0.097 | 7.176 | 7.464 | 1.63x |
| naersk | transitive-dependency.build | 10 | 9.906 | 9.864 | 0.077 | 9.814 | 10.012 | 2.19x |
| rustPlatform | transitive-dependency.build | 10 | 9.763 | 9.775 | 0.071 | 9.620 | 9.854 | 2.16x |
| bloomery | transitive-dependency.check | 10 | 4.461 | 4.466 | 0.056 | 4.392 | 4.547 | 1.00x |
| cargo2nix | transitive-dependency.check | 10 | 5.703 | 5.655 | 0.129 | 5.574 | 6.020 | 1.28x* |
| crane | transitive-dependency.check | 10 | 14.642 | 14.577 | 0.173 | 14.448 | 14.878 | 3.28x |
| crate2nix | transitive-dependency.check | 10 | 7.554 | 7.529 | 0.168 | 7.379 | 7.892 | 1.69x* |
| naersk | transitive-dependency.check | 10 | 12.398 | 12.396 | 0.118 | 12.180 | 12.584 | 2.78x* |
| rustPlatform | transitive-dependency.check | 10 | 9.795 | 9.790 | 0.093 | 9.633 | 10.014 | 2.20x* |

## Mode: equivalent

Every builder compiled with Cargo's release flags, the stdenv linker, and a matched check scope.

### Feature matrix

What each tool's `check` variant covers in this mode:

| Tool | Package | Tests | Clippy | Docs | Doctests | Granularity |
| --- | --- | --- | --- | --- | --- | --- |
| bloomery | yes | yes | yes | yes | yes | per-crate |
| cargo2nix | yes | yes | no | no | no | per-crate |
| crane | yes | yes | yes | yes | yes | workspace |
| crate2nix | yes | yes | yes | no | no | per-crate |
| naersk | yes | yes | yes | yes | yes | workspace |
| rustPlatform | yes | yes | no | no | yes | workspace |

`per-crate` tools expose a separate derivation for each workspace crate;
`workspace` tools build the whole workspace in one derivation.

### Compiler settings

| Tool | Linker | Codegen units | Test binaries | Toolchain |
| --- | --- | --- | --- | --- |
| bloomery | stdenv cc | 16 | release | nixpkgs |
| cargo2nix | stdenv cc | 16 | release | nixpkgs |
| crane | stdenv cc | 16 | release | nixpkgs |
| crate2nix | stdenv cc | 16 | release | nixpkgs |
| naersk | stdenv cc | 16 | release | nixpkgs |
| rustPlatform | stdenv cc | 16 | release | nixpkgs |

Recorded gaps:

- Build scripts and proc-macros follow each builder's own optimization level.
- Bloomery also runs its treefmt and lock-consistency checks.
- cargo2nix runs no clippy, docs, or doctests.
- crate2nix runs no docs or doctests.
- naersk's doc check builds the workspace before running rustdoc.
- rustPlatform runs no clippy or docs.

### Summary

Values are the ratio of means to Bloomery (lower is faster); Bloomery's
absolute mean is shown in seconds. `~` marks a ratio whose means differ by
less than the larger standard deviation. `*` marks a `check` suite without
clippy or docs.

#### simple

Single binary and one library with a single registry dependency.

Check coverage in the `check` variant: `bloomery` (test, clippy, doc, doctest); `cargo2nix` (test); `crane` (test, clippy, doc, doctest); `crate2nix` (test, clippy); `naersk` (test, clippy, doc, doctest); `rustPlatform` (test, doctest).

| Scenario | Bloomery (s) | cargo2nix | crane | crate2nix | naersk | rustPlatform |
| --- | --- | --- | --- | --- | --- | --- |
| member-add.build | 1.464 | 1.77x | 1.29x | 0.89x | ~1.05x | 0.90x |
| member-dependency-source.build | 1.503 | 1.74x | 0.77x | 0.91x | 0.76x | 0.85x |
| member-dependency-source.check | 2.008 | 1.42x* | 0.57x | 0.91x* | 0.62x | 0.60x* |
| member-source.build | 1.281 | 2.07x | 0.92x | 0.87x | 0.89x | ~1.00x |
| member-source.check | 1.625 | 1.79x* | 0.69x | ~0.97x* | 0.76x | 0.74x* |
| no-change.build | 0.198 | ~1.08x | ~1.03x | ~0.97x | ~0.90x | ~1.05x |
| no-change.check | 0.191 | ~1.09x* | ~1.13x | ~1.00x* | ~0.99x | ~0.94x* |
| registry-dependency.build | 1.103 | 2.50x | 1.30x | ~0.98x | 0.92x | 0.78x |
| registry-dependency.check | 1.237 | 2.26x* | 1.14x | ~1.02x* | 1.13x | 0.76x* |
| test-source.build | 0.885 | 2.95x | 1.33x | 1.53x | 1.36x | 1.45x |
| test-source.check | 1.949 | 1.47x* | 0.56x | 0.90x* | 0.66x | 0.62x* |

#### standard

Workspace with axum and clap dependencies across several members.

Check coverage in the `check` variant: `bloomery` (test, clippy, doc, doctest); `cargo2nix` (test); `crane` (test, clippy, doc, doctest); `crate2nix` (test, clippy); `naersk` (test, clippy, doc, doctest); `rustPlatform` (test, doctest).

| Scenario | Bloomery (s) | cargo2nix | crane | crate2nix | naersk | rustPlatform |
| --- | --- | --- | --- | --- | --- | --- |
| member-add.build | 2.037 | 2.69x | 7.39x | 0.86x | 4.92x | 4.70x |
| member-dependency-source.build | 3.441 | 1.58x | 0.66x | 0.75x | 0.61x | 2.79x |
| member-dependency-source.check | 3.785 | 1.42x* | 0.67x | 0.82x* | 0.73x | 2.93x* |
| member-source.build | 1.911 | 2.84x | 1.17x | 0.79x | 1.06x | 4.99x |
| member-source.check | 2.276 | 2.36x* | ~1.12x | 0.90x* | 1.26x | 4.85x* |
| no-change.build | 0.184 | ~1.10x | ~1.14x | ~1.02x | ~1.13x | ~1.14x |
| no-change.check | 0.189 | ~1.09x* | ~1.11x | ~1.01x* | ~1.10x | ~1.13x* |
| registry-dependency.build | 9.758 | 1.37x | 1.49x | 0.75x | 1.02x | 0.94x |
| registry-dependency.check | 9.365 | 1.40x* | 1.56x | 0.81x* | 2.05x | 1.14x* |
| test-source.build | 0.941 | 5.79x | 2.32x | 2.78x | 2.11x | 10.25x |
| test-source.check | 1.950 | 2.74x* | 1.29x | 1.53x* | 1.28x | 5.68x* |
| transitive-dependency.build | 4.494 | 1.55x | 3.26x | 0.89x | 2.21x | 2.06x |
| transitive-dependency.check | 4.415 | 1.60x* | 3.32x | 0.97x* | 4.40x | 2.42x* |

### Details

#### simple

| Builder | Scenario | Runs | Mean (s) | Median (s) | Stddev (s) | Min (s) | Max (s) | Ratio to Bloomery |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| bloomery | member-add.build | 10 | 1.464 | 1.448 | 0.047 | 1.417 | 1.579 | 1.00x |
| cargo2nix | member-add.build | 10 | 2.596 | 2.548 | 0.096 | 2.505 | 2.769 | 1.77x |
| crane | member-add.build | 10 | 1.890 | 1.879 | 0.069 | 1.805 | 2.022 | 1.29x |
| crate2nix | member-add.build | 10 | 1.307 | 1.266 | 0.098 | 1.218 | 1.510 | 0.89x |
| naersk | member-add.build | 10 | 1.542 | 1.505 | 0.099 | 1.466 | 1.755 | ~1.05x |
| rustPlatform | member-add.build | 10 | 1.310 | 1.276 | 0.099 | 1.209 | 1.486 | 0.90x |
| bloomery | member-dependency-source.build | 10 | 1.503 | 1.477 | 0.086 | 1.453 | 1.742 | 1.00x |
| cargo2nix | member-dependency-source.build | 10 | 2.615 | 2.585 | 0.088 | 2.534 | 2.809 | 1.74x |
| crane | member-dependency-source.build | 10 | 1.158 | 1.127 | 0.067 | 1.107 | 1.287 | 0.77x |
| crate2nix | member-dependency-source.build | 10 | 1.365 | 1.317 | 0.122 | 1.265 | 1.599 | 0.91x |
| naersk | member-dependency-source.build | 10 | 1.140 | 1.095 | 0.103 | 1.070 | 1.368 | 0.76x |
| rustPlatform | member-dependency-source.build | 10 | 1.282 | 1.244 | 0.074 | 1.201 | 1.399 | 0.85x |
| bloomery | member-dependency-source.check | 10 | 2.008 | 1.975 | 0.093 | 1.954 | 2.261 | 1.00x |
| cargo2nix | member-dependency-source.check | 10 | 2.845 | 2.882 | 0.119 | 2.667 | 2.958 | 1.42x* |
| crane | member-dependency-source.check | 10 | 1.135 | 1.102 | 0.076 | 1.061 | 1.254 | 0.57x |
| crate2nix | member-dependency-source.check | 10 | 1.836 | 1.873 | 0.118 | 1.683 | 1.951 | 0.91x* |
| naersk | member-dependency-source.check | 10 | 1.247 | 1.210 | 0.092 | 1.176 | 1.435 | 0.62x |
| rustPlatform | member-dependency-source.check | 10 | 1.207 | 1.172 | 0.081 | 1.148 | 1.396 | 0.60x* |
| bloomery | member-source.build | 10 | 1.281 | 1.238 | 0.104 | 1.184 | 1.438 | 1.00x |
| cargo2nix | member-source.build | 10 | 2.656 | 2.641 | 0.113 | 2.514 | 2.822 | 2.07x |
| crane | member-source.build | 10 | 1.177 | 1.147 | 0.084 | 1.103 | 1.364 | 0.92x |
| crate2nix | member-source.build | 10 | 1.114 | 1.072 | 0.106 | 1.030 | 1.354 | 0.87x |
| naersk | member-source.build | 10 | 1.135 | 1.092 | 0.091 | 1.072 | 1.307 | 0.89x |
| rustPlatform | member-source.build | 10 | 1.276 | 1.244 | 0.079 | 1.194 | 1.424 | ~1.00x |
| bloomery | member-source.check | 10 | 1.625 | 1.619 | 0.031 | 1.575 | 1.680 | 1.00x |
| cargo2nix | member-source.check | 10 | 2.913 | 2.950 | 0.082 | 2.713 | 3.007 | 1.79x* |
| crane | member-source.check | 10 | 1.119 | 1.075 | 0.088 | 1.061 | 1.307 | 0.69x |
| crate2nix | member-source.check | 10 | 1.572 | 1.544 | 0.098 | 1.478 | 1.772 | ~0.97x* |
| naersk | member-source.check | 10 | 1.235 | 1.207 | 0.088 | 1.136 | 1.421 | 0.76x |
| rustPlatform | member-source.check | 10 | 1.207 | 1.183 | 0.053 | 1.154 | 1.307 | 0.74x* |
| bloomery | no-change.build | 10 | 0.198 | 0.150 | 0.093 | 0.138 | 0.376 | 1.00x |
| cargo2nix | no-change.build | 10 | 0.214 | 0.151 | 0.105 | 0.142 | 0.375 | ~1.08x |
| crane | no-change.build | 10 | 0.204 | 0.170 | 0.063 | 0.157 | 0.315 | ~1.03x |
| crate2nix | no-change.build | 10 | 0.191 | 0.160 | 0.066 | 0.150 | 0.322 | ~0.97x |
| naersk | no-change.build | 10 | 0.178 | 0.158 | 0.060 | 0.143 | 0.342 | ~0.90x |
| rustPlatform | no-change.build | 10 | 0.207 | 0.165 | 0.080 | 0.147 | 0.370 | ~1.05x |
| bloomery | no-change.check | 10 | 0.191 | 0.167 | 0.054 | 0.155 | 0.294 | 1.00x |
| cargo2nix | no-change.check | 10 | 0.208 | 0.165 | 0.075 | 0.154 | 0.335 | ~1.09x* |
| crane | no-change.check | 10 | 0.216 | 0.158 | 0.101 | 0.142 | 0.388 | ~1.13x |
| crate2nix | no-change.check | 10 | 0.192 | 0.167 | 0.057 | 0.146 | 0.302 | ~1.00x* |
| naersk | no-change.check | 10 | 0.189 | 0.164 | 0.059 | 0.153 | 0.324 | ~0.99x |
| rustPlatform | no-change.check | 10 | 0.180 | 0.158 | 0.061 | 0.147 | 0.344 | ~0.94x* |
| bloomery | registry-dependency.build | 10 | 1.103 | 1.098 | 0.031 | 1.052 | 1.156 | 1.00x |
| cargo2nix | registry-dependency.build | 10 | 2.755 | 2.749 | 0.045 | 2.690 | 2.833 | 2.50x |
| crane | registry-dependency.build | 10 | 1.431 | 1.430 | 0.031 | 1.383 | 1.476 | 1.30x |
| crate2nix | registry-dependency.build | 10 | 1.082 | 1.064 | 0.042 | 1.040 | 1.139 | ~0.98x |
| naersk | registry-dependency.build | 10 | 1.016 | 1.016 | 0.028 | 0.969 | 1.062 | 0.92x |
| rustPlatform | registry-dependency.build | 10 | 0.866 | 0.831 | 0.081 | 0.811 | 1.017 | 0.78x |
| bloomery | registry-dependency.check | 10 | 1.237 | 1.257 | 0.138 | 1.080 | 1.392 | 1.00x |
| cargo2nix | registry-dependency.check | 10 | 2.791 | 2.811 | 0.119 | 2.645 | 2.949 | 2.26x* |
| crane | registry-dependency.check | 10 | 1.407 | 1.409 | 0.032 | 1.356 | 1.474 | 1.14x |
| crate2nix | registry-dependency.check | 10 | 1.259 | 1.248 | 0.041 | 1.218 | 1.356 | ~1.02x* |
| naersk | registry-dependency.check | 10 | 1.394 | 1.428 | 0.068 | 1.281 | 1.450 | 1.13x |
| rustPlatform | registry-dependency.check | 10 | 0.942 | 1.015 | 0.123 | 0.752 | 1.025 | 0.76x* |
| bloomery | test-source.build | 10 | 0.885 | 0.872 | 0.055 | 0.823 | 0.959 | 1.00x |
| cargo2nix | test-source.build | 10 | 2.613 | 2.568 | 0.084 | 2.534 | 2.761 | 2.95x |
| crane | test-source.build | 10 | 1.179 | 1.134 | 0.101 | 1.115 | 1.374 | 1.33x |
| crate2nix | test-source.build | 10 | 1.350 | 1.346 | 0.084 | 1.259 | 1.526 | 1.53x |
| naersk | test-source.build | 10 | 1.203 | 1.169 | 0.108 | 1.065 | 1.404 | 1.36x |
| rustPlatform | test-source.build | 10 | 1.284 | 1.242 | 0.083 | 1.198 | 1.415 | 1.45x |
| bloomery | test-source.check | 10 | 1.949 | 1.953 | 0.011 | 1.931 | 1.961 | 1.00x |
| cargo2nix | test-source.check | 10 | 2.863 | 2.906 | 0.120 | 2.667 | 3.007 | 1.47x* |
| crane | test-source.check | 10 | 1.099 | 1.075 | 0.070 | 1.062 | 1.295 | 0.56x |
| crate2nix | test-source.check | 10 | 1.753 | 1.711 | 0.097 | 1.649 | 1.910 | 0.90x* |
| naersk | test-source.check | 10 | 1.277 | 1.242 | 0.091 | 1.180 | 1.439 | 0.66x |
| rustPlatform | test-source.check | 10 | 1.204 | 1.169 | 0.071 | 1.142 | 1.345 | 0.62x* |

#### standard

| Builder | Scenario | Runs | Mean (s) | Median (s) | Stddev (s) | Min (s) | Max (s) | Ratio to Bloomery |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| bloomery | member-add.build | 10 | 2.037 | 2.033 | 0.031 | 1.992 | 2.083 | 1.00x |
| cargo2nix | member-add.build | 10 | 5.481 | 5.481 | 0.074 | 5.361 | 5.601 | 2.69x |
| crane | member-add.build | 10 | 15.050 | 15.024 | 0.118 | 14.923 | 15.296 | 7.39x |
| crate2nix | member-add.build | 10 | 1.760 | 1.714 | 0.096 | 1.676 | 1.924 | 0.86x |
| naersk | member-add.build | 10 | 10.020 | 9.975 | 0.173 | 9.880 | 10.494 | 4.92x |
| rustPlatform | member-add.build | 10 | 9.574 | 9.562 | 0.077 | 9.492 | 9.736 | 4.70x |
| bloomery | member-dependency-source.build | 10 | 3.441 | 3.448 | 0.105 | 3.286 | 3.586 | 1.00x |
| cargo2nix | member-dependency-source.build | 10 | 5.445 | 5.426 | 0.047 | 5.390 | 5.558 | 1.58x |
| crane | member-dependency-source.build | 10 | 2.270 | 2.207 | 0.182 | 2.112 | 2.659 | 0.66x |
| crate2nix | member-dependency-source.build | 10 | 2.583 | 2.530 | 0.104 | 2.504 | 2.782 | 0.75x |
| naersk | member-dependency-source.build | 10 | 2.106 | 2.037 | 0.205 | 1.951 | 2.623 | 0.61x |
| rustPlatform | member-dependency-source.build | 10 | 9.588 | 9.506 | 0.166 | 9.440 | 9.835 | 2.79x |
| bloomery | member-dependency-source.check | 10 | 3.785 | 3.776 | 0.128 | 3.640 | 4.018 | 1.00x |
| cargo2nix | member-dependency-source.check | 10 | 5.377 | 5.339 | 0.144 | 5.170 | 5.629 | 1.42x* |
| crane | member-dependency-source.check | 10 | 2.550 | 2.520 | 0.360 | 2.176 | 3.169 | 0.67x |
| crate2nix | member-dependency-source.check | 10 | 3.097 | 3.063 | 0.114 | 2.969 | 3.275 | 0.82x* |
| naersk | member-dependency-source.check | 10 | 2.779 | 2.449 | 0.545 | 2.308 | 3.555 | 0.73x |
| rustPlatform | member-dependency-source.check | 10 | 11.093 | 11.029 | 0.162 | 10.918 | 11.429 | 2.93x* |
| bloomery | member-source.build | 10 | 1.911 | 1.940 | 0.049 | 1.838 | 1.955 | 1.00x |
| cargo2nix | member-source.build | 10 | 5.435 | 5.448 | 0.067 | 5.338 | 5.570 | 2.84x |
| crane | member-source.build | 10 | 2.239 | 2.160 | 0.175 | 2.105 | 2.633 | 1.17x |
| crate2nix | member-source.build | 10 | 1.513 | 1.497 | 0.074 | 1.442 | 1.700 | 0.79x |
| naersk | member-source.build | 10 | 2.024 | 1.981 | 0.091 | 1.972 | 2.266 | 1.06x |
| rustPlatform | member-source.build | 10 | 9.539 | 9.536 | 0.105 | 9.389 | 9.690 | 4.99x |
| bloomery | member-source.check | 10 | 2.276 | 2.206 | 0.128 | 2.177 | 2.518 | 1.00x |
| cargo2nix | member-source.check | 10 | 5.382 | 5.328 | 0.111 | 5.285 | 5.591 | 2.36x* |
| crane | member-source.check | 10 | 2.557 | 2.578 | 0.318 | 2.190 | 3.042 | ~1.12x |
| crate2nix | member-source.check | 10 | 2.044 | 2.036 | 0.081 | 1.954 | 2.236 | 0.90x* |
| naersk | member-source.check | 10 | 2.864 | 2.771 | 0.528 | 2.338 | 3.947 | 1.26x |
| rustPlatform | member-source.check | 10 | 11.038 | 11.039 | 0.119 | 10.846 | 11.260 | 4.85x* |
| bloomery | no-change.build | 10 | 0.184 | 0.152 | 0.075 | 0.138 | 0.338 | 1.00x |
| cargo2nix | no-change.build | 10 | 0.203 | 0.153 | 0.087 | 0.143 | 0.366 | ~1.10x |
| crane | no-change.build | 10 | 0.210 | 0.159 | 0.085 | 0.151 | 0.379 | ~1.14x |
| crate2nix | no-change.build | 10 | 0.188 | 0.151 | 0.083 | 0.139 | 0.369 | ~1.02x |
| naersk | no-change.build | 10 | 0.208 | 0.160 | 0.085 | 0.148 | 0.345 | ~1.13x |
| rustPlatform | no-change.build | 10 | 0.211 | 0.161 | 0.086 | 0.152 | 0.361 | ~1.14x |
| bloomery | no-change.check | 10 | 0.189 | 0.177 | 0.039 | 0.168 | 0.297 | 1.00x |
| cargo2nix | no-change.check | 10 | 0.205 | 0.171 | 0.071 | 0.154 | 0.371 | ~1.09x* |
| crane | no-change.check | 10 | 0.209 | 0.168 | 0.083 | 0.155 | 0.402 | ~1.11x |
| crate2nix | no-change.check | 10 | 0.190 | 0.158 | 0.070 | 0.150 | 0.328 | ~1.01x* |
| naersk | no-change.check | 10 | 0.207 | 0.167 | 0.076 | 0.151 | 0.367 | ~1.10x |
| rustPlatform | no-change.check | 10 | 0.212 | 0.169 | 0.079 | 0.156 | 0.370 | ~1.13x* |
| bloomery | registry-dependency.build | 10 | 9.758 | 9.760 | 0.130 | 9.515 | 9.950 | 1.00x |
| cargo2nix | registry-dependency.build | 10 | 13.334 | 13.343 | 0.142 | 13.095 | 13.489 | 1.37x |
| crane | registry-dependency.build | 10 | 14.564 | 14.544 | 0.075 | 14.484 | 14.745 | 1.49x |
| crate2nix | registry-dependency.build | 10 | 7.294 | 7.266 | 0.117 | 7.193 | 7.580 | 0.75x |
| naersk | registry-dependency.build | 10 | 9.935 | 9.931 | 0.090 | 9.780 | 10.063 | 1.02x |
| rustPlatform | registry-dependency.build | 10 | 9.147 | 9.124 | 0.107 | 9.049 | 9.343 | 0.94x |
| bloomery | registry-dependency.check | 10 | 9.365 | 9.379 | 0.107 | 9.140 | 9.486 | 1.00x |
| cargo2nix | registry-dependency.check | 10 | 13.141 | 13.122 | 0.110 | 12.960 | 13.359 | 1.40x* |
| crane | registry-dependency.check | 10 | 14.634 | 14.593 | 0.157 | 14.458 | 14.911 | 1.56x |
| crate2nix | registry-dependency.check | 10 | 7.565 | 7.510 | 0.146 | 7.392 | 7.812 | 0.81x* |
| naersk | registry-dependency.check | 10 | 19.228 | 19.249 | 0.118 | 19.036 | 19.406 | 2.05x |
| rustPlatform | registry-dependency.check | 10 | 10.672 | 10.646 | 0.151 | 10.476 | 10.993 | 1.14x* |
| bloomery | test-source.build | 10 | 0.941 | 0.947 | 0.014 | 0.912 | 0.955 | 1.00x |
| cargo2nix | test-source.build | 10 | 5.451 | 5.446 | 0.069 | 5.346 | 5.550 | 5.79x |
| crane | test-source.build | 10 | 2.184 | 2.139 | 0.110 | 2.089 | 2.416 | 2.32x |
| crate2nix | test-source.build | 10 | 2.614 | 2.578 | 0.089 | 2.494 | 2.774 | 2.78x |
| naersk | test-source.build | 10 | 1.988 | 1.962 | 0.053 | 1.952 | 2.118 | 2.11x |
| rustPlatform | test-source.build | 10 | 9.649 | 9.631 | 0.090 | 9.515 | 9.824 | 10.25x |
| bloomery | test-source.check | 10 | 1.950 | 1.953 | 0.010 | 1.927 | 1.959 | 1.00x |
| cargo2nix | test-source.check | 10 | 5.349 | 5.343 | 0.111 | 5.217 | 5.550 | 2.74x* |
| crane | test-source.check | 10 | 2.523 | 2.438 | 0.393 | 2.150 | 3.380 | 1.29x |
| crate2nix | test-source.check | 10 | 2.992 | 2.987 | 0.037 | 2.949 | 3.083 | 1.53x* |
| naersk | test-source.check | 10 | 2.488 | 2.416 | 0.204 | 2.301 | 2.969 | 1.28x |
| rustPlatform | test-source.check | 10 | 11.074 | 11.047 | 0.119 | 10.915 | 11.337 | 5.68x* |
| bloomery | transitive-dependency.build | 10 | 4.494 | 4.495 | 0.011 | 4.479 | 4.516 | 1.00x |
| cargo2nix | transitive-dependency.build | 10 | 6.975 | 7.004 | 0.076 | 6.856 | 7.101 | 1.55x |
| crane | transitive-dependency.build | 10 | 14.662 | 14.602 | 0.173 | 14.462 | 14.949 | 3.26x |
| crate2nix | transitive-dependency.build | 10 | 4.003 | 4.008 | 0.046 | 3.941 | 4.083 | 0.89x |
| naersk | transitive-dependency.build | 10 | 9.950 | 9.941 | 0.113 | 9.819 | 10.113 | 2.21x |
| rustPlatform | transitive-dependency.build | 10 | 9.239 | 9.229 | 0.114 | 9.093 | 9.386 | 2.06x |
| bloomery | transitive-dependency.check | 10 | 4.415 | 4.424 | 0.052 | 4.311 | 4.473 | 1.00x |
| cargo2nix | transitive-dependency.check | 10 | 7.071 | 7.057 | 0.054 | 7.012 | 7.165 | 1.60x* |
| crane | transitive-dependency.check | 10 | 14.654 | 14.645 | 0.096 | 14.508 | 14.841 | 3.32x |
| crate2nix | transitive-dependency.check | 10 | 4.295 | 4.278 | 0.079 | 4.178 | 4.435 | 0.97x* |
| naersk | transitive-dependency.check | 10 | 19.410 | 19.406 | 0.165 | 19.166 | 19.668 | 4.40x |
| rustPlatform | transitive-dependency.check | 10 | 10.688 | 10.662 | 0.119 | 10.580 | 10.986 | 2.42x* |
