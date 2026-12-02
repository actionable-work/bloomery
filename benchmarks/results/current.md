# Bloomery benchmark current state

- Run: 2026-11-25T16:52:37.142151+00:00
- Kernel: 6.18.47
- CPU: AMD RYZEN AI MAX+ 395 w/ Radeon 8060S
- Cores: 16 physical / 32 logical
- Memory: 62.6 GiB
- Target system: x86_64-linux
- nixpkgs: d5cc6833999746cffdfe0598f7bc801a57b887a9
- Rust: rustc 1.99.1
- bloomery inputs: repository ec2a0820e6c1
- cargo2nix inputs: cargo2nix a709c74619e1, rust-overlay 5aa410a1df0e
- crane inputs: crane 47b6b27ed9a3
- crate2nix inputs: crate2nix 1cb60331b14f
- naersk inputs: naersk 9aa07bb0256d
- Modes: idiomatic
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

Fixture groups:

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

#### standard

Workspace with axum and clap dependencies across several members.

Check coverage in the `check` variant: `bloomery` (test, clippy, doc, doctest); `cargo2nix` (test); `crane` (test, clippy, doc); `crate2nix` (test); `naersk` (test, clippy, doctest); `rustPlatform` (test, doctest).

| Scenario | Bloomery (s) | cargo2nix | crane | crate2nix | naersk | rustPlatform |
| --- | --- | --- | --- | --- | --- | --- |
| member-add.build | 1.755 | 2.85x | 8.57x | 1.10x | 5.68x | 5.78x |
| member-dependency-source.build | 2.610 | 1.90x | 0.87x | 1.17x | 0.78x | 3.88x |
| member-dependency-source.check | 3.207 | 1.54x* | 0.75x | 1.10x* | 0.69x* | 3.14x* |
| member-source.build | 1.621 | 3.05x | 1.40x | 1.08x | 1.28x | 6.23x |
| member-source.check | 1.981 | 2.49x* | 1.25x | 1.11x* | ~1.05x* | 5.07x* |
| no-change.build | 0.189 | ~0.99x | ~1.05x | ~1.05x | ~1.11x | ~1.03x |
| no-change.check | 0.208 | ~0.91x* | ~1.03x | ~0.93x* | ~1.01x* | ~1.02x* |
| registry-dependency.build | 7.254 | 1.56x | 2.02x | 1.32x | 1.38x | 1.34x |
| registry-dependency.check | 7.349 | 1.50x* | 2.00x | 1.34x* | 1.69x* | 1.32x* |
| test-source.build | 0.913 | 5.51x | 2.38x | 3.38x | 2.24x | 11.21x |
| test-source.check | 1.752 | 2.81x* | 1.42x | 2.04x* | 1.17x* | 5.82x* |
| transitive-dependency.build | 4.006 | 1.41x | 3.65x | 1.82x | 2.49x | 2.44x |
| transitive-dependency.check | 4.009 | 1.44x* | 3.64x | 1.88x* | 3.10x* | 2.43x* |

### Details

#### standard

| Builder | Scenario | Runs | Mean (s) | Median (s) | Stddev (s) | Min (s) | Max (s) | Ratio to Bloomery |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| bloomery | member-add.build | 10 | 1.755 | 1.733 | 0.074 | 1.704 | 1.958 | 1.00x |
| cargo2nix | member-add.build | 10 | 4.999 | 4.999 | 0.076 | 4.867 | 5.133 | 2.85x |
| crane | member-add.build | 10 | 15.039 | 15.024 | 0.102 | 14.812 | 15.196 | 8.57x |
| crate2nix | member-add.build | 10 | 1.936 | 1.910 | 0.082 | 1.809 | 2.028 | 1.10x |
| naersk | member-add.build | 10 | 9.965 | 10.011 | 0.093 | 9.829 | 10.099 | 5.68x |
| rustPlatform | member-add.build | 10 | 10.140 | 10.135 | 0.084 | 10.031 | 10.311 | 5.78x |
| bloomery | member-dependency-source.build | 10 | 2.610 | 2.562 | 0.107 | 2.513 | 2.786 | 1.00x |
| cargo2nix | member-dependency-source.build | 10 | 4.956 | 4.949 | 0.084 | 4.843 | 5.153 | 1.90x |
| crane | member-dependency-source.build | 10 | 2.267 | 2.211 | 0.181 | 2.087 | 2.638 | 0.87x |
| crate2nix | member-dependency-source.build | 10 | 3.043 | 3.024 | 0.070 | 2.976 | 3.233 | 1.17x |
| naersk | member-dependency-source.build | 10 | 2.037 | 2.002 | 0.099 | 1.950 | 2.240 | 0.78x |
| rustPlatform | member-dependency-source.build | 10 | 10.116 | 10.094 | 0.122 | 9.947 | 10.334 | 3.88x |
| bloomery | member-dependency-source.check | 10 | 3.207 | 3.182 | 0.107 | 3.099 | 3.383 | 1.00x |
| cargo2nix | member-dependency-source.check | 10 | 4.938 | 4.945 | 0.033 | 4.857 | 4.982 | 1.54x* |
| crane | member-dependency-source.check | 10 | 2.413 | 2.366 | 0.237 | 2.162 | 2.865 | 0.75x |
| crate2nix | member-dependency-source.check | 10 | 3.535 | 3.479 | 0.108 | 3.467 | 3.744 | 1.10x* |
| naersk | member-dependency-source.check | 10 | 2.224 | 2.114 | 0.317 | 1.959 | 2.927 | 0.69x* |
| rustPlatform | member-dependency-source.check | 10 | 10.062 | 10.057 | 0.075 | 9.985 | 10.252 | 3.14x* |
| bloomery | member-source.build | 10 | 1.621 | 1.580 | 0.082 | 1.526 | 1.732 | 1.00x |
| cargo2nix | member-source.build | 10 | 4.940 | 4.942 | 0.042 | 4.865 | 4.995 | 3.05x |
| crane | member-source.build | 10 | 2.270 | 2.173 | 0.232 | 2.101 | 2.854 | 1.40x |
| crate2nix | member-source.build | 10 | 1.757 | 1.666 | 0.130 | 1.641 | 1.958 | 1.08x |
| naersk | member-source.build | 10 | 2.080 | 2.025 | 0.165 | 1.934 | 2.490 | 1.28x |
| rustPlatform | member-source.build | 10 | 10.093 | 10.068 | 0.117 | 10.008 | 10.409 | 6.23x |
| bloomery | member-source.check | 10 | 1.981 | 1.985 | 0.021 | 1.952 | 2.021 | 1.00x |
| cargo2nix | member-source.check | 10 | 4.937 | 4.949 | 0.065 | 4.839 | 5.057 | 2.49x* |
| crane | member-source.check | 10 | 2.475 | 2.332 | 0.337 | 2.178 | 2.964 | 1.25x |
| crate2nix | member-source.check | 10 | 2.205 | 2.194 | 0.088 | 2.083 | 2.334 | 1.11x* |
| naersk | member-source.check | 10 | 2.070 | 2.017 | 0.134 | 1.939 | 2.371 | ~1.05x* |
| rustPlatform | member-source.check | 10 | 10.033 | 9.997 | 0.089 | 9.938 | 10.240 | 5.07x* |
| bloomery | no-change.build | 10 | 0.189 | 0.161 | 0.062 | 0.147 | 0.316 | 1.00x |
| cargo2nix | no-change.build | 10 | 0.188 | 0.154 | 0.079 | 0.140 | 0.363 | ~0.99x |
| crane | no-change.build | 10 | 0.198 | 0.162 | 0.083 | 0.143 | 0.365 | ~1.05x |
| crate2nix | no-change.build | 10 | 0.198 | 0.151 | 0.098 | 0.143 | 0.390 | ~1.05x |
| naersk | no-change.build | 10 | 0.209 | 0.161 | 0.082 | 0.156 | 0.370 | ~1.11x |
| rustPlatform | no-change.build | 10 | 0.194 | 0.155 | 0.083 | 0.141 | 0.355 | ~1.03x |
| bloomery | no-change.check | 10 | 0.208 | 0.180 | 0.077 | 0.167 | 0.417 | 1.00x |
| cargo2nix | no-change.check | 10 | 0.189 | 0.167 | 0.052 | 0.155 | 0.288 | ~0.91x* |
| crane | no-change.check | 10 | 0.214 | 0.153 | 0.101 | 0.143 | 0.373 | ~1.03x |
| crate2nix | no-change.check | 10 | 0.193 | 0.170 | 0.050 | 0.160 | 0.301 | ~0.93x* |
| naersk | no-change.check | 10 | 0.211 | 0.153 | 0.098 | 0.150 | 0.413 | ~1.01x* |
| rustPlatform | no-change.check | 10 | 0.213 | 0.155 | 0.100 | 0.145 | 0.404 | ~1.02x* |
| bloomery | registry-dependency.build | 10 | 7.254 | 7.226 | 0.086 | 7.129 | 7.407 | 1.00x |
| cargo2nix | registry-dependency.build | 10 | 11.336 | 11.309 | 0.200 | 11.046 | 11.677 | 1.56x |
| crane | registry-dependency.build | 10 | 14.675 | 14.693 | 0.083 | 14.525 | 14.800 | 2.02x |
| crate2nix | registry-dependency.build | 10 | 9.549 | 9.552 | 0.072 | 9.413 | 9.671 | 1.32x |
| naersk | registry-dependency.build | 10 | 10.009 | 9.995 | 0.190 | 9.719 | 10.336 | 1.38x |
| rustPlatform | registry-dependency.build | 10 | 9.716 | 9.721 | 0.083 | 9.605 | 9.878 | 1.34x |
| bloomery | registry-dependency.check | 10 | 7.349 | 7.390 | 0.107 | 7.084 | 7.425 | 1.00x |
| cargo2nix | registry-dependency.check | 10 | 11.022 | 11.004 | 0.117 | 10.915 | 11.334 | 1.50x* |
| crane | registry-dependency.check | 10 | 14.680 | 14.712 | 0.104 | 14.410 | 14.771 | 2.00x |
| crate2nix | registry-dependency.check | 10 | 9.856 | 9.838 | 0.111 | 9.710 | 9.989 | 1.34x* |
| naersk | registry-dependency.check | 10 | 12.426 | 12.439 | 0.075 | 12.312 | 12.518 | 1.69x* |
| rustPlatform | registry-dependency.check | 10 | 9.723 | 9.688 | 0.147 | 9.562 | 9.983 | 1.32x* |
| bloomery | test-source.build | 10 | 0.913 | 0.911 | 0.035 | 0.867 | 0.957 | 1.00x |
| cargo2nix | test-source.build | 10 | 5.026 | 5.010 | 0.134 | 4.864 | 5.343 | 5.51x |
| crane | test-source.build | 10 | 2.169 | 2.115 | 0.117 | 2.074 | 2.403 | 2.38x |
| crate2nix | test-source.build | 10 | 3.083 | 3.049 | 0.092 | 3.001 | 3.253 | 3.38x |
| naersk | test-source.build | 10 | 2.045 | 2.022 | 0.103 | 1.973 | 2.330 | 2.24x |
| rustPlatform | test-source.build | 10 | 10.233 | 10.265 | 0.103 | 10.084 | 10.375 | 11.21x |
| bloomery | test-source.check | 10 | 1.752 | 1.712 | 0.119 | 1.622 | 1.960 | 1.00x |
| cargo2nix | test-source.check | 10 | 4.930 | 4.949 | 0.058 | 4.774 | 4.975 | 2.81x* |
| crane | test-source.check | 10 | 2.484 | 2.357 | 0.366 | 2.177 | 3.308 | 1.42x |
| crate2nix | test-source.check | 10 | 3.571 | 3.520 | 0.119 | 3.463 | 3.816 | 2.04x* |
| naersk | test-source.check | 10 | 2.046 | 2.002 | 0.096 | 1.970 | 2.268 | 1.17x* |
| rustPlatform | test-source.check | 10 | 10.198 | 10.158 | 0.135 | 10.014 | 10.417 | 5.82x* |
| bloomery | transitive-dependency.build | 10 | 4.006 | 4.014 | 0.035 | 3.908 | 4.026 | 1.00x |
| cargo2nix | transitive-dependency.build | 10 | 5.632 | 5.620 | 0.075 | 5.528 | 5.771 | 1.41x |
| crane | transitive-dependency.build | 10 | 14.602 | 14.586 | 0.096 | 14.439 | 14.722 | 3.65x |
| crate2nix | transitive-dependency.build | 10 | 7.281 | 7.249 | 0.127 | 7.121 | 7.584 | 1.82x |
| naersk | transitive-dependency.build | 10 | 9.976 | 9.976 | 0.069 | 9.831 | 10.110 | 2.49x |
| rustPlatform | transitive-dependency.build | 10 | 9.775 | 9.704 | 0.147 | 9.642 | 9.987 | 2.44x |
| bloomery | transitive-dependency.check | 10 | 4.009 | 4.006 | 0.040 | 3.946 | 4.090 | 1.00x |
| cargo2nix | transitive-dependency.check | 10 | 5.764 | 5.739 | 0.107 | 5.661 | 6.036 | 1.44x* |
| crane | transitive-dependency.check | 10 | 14.612 | 14.593 | 0.083 | 14.499 | 14.736 | 3.64x |
| crate2nix | transitive-dependency.check | 10 | 7.526 | 7.498 | 0.098 | 7.382 | 7.674 | 1.88x* |
| naersk | transitive-dependency.check | 10 | 12.423 | 12.468 | 0.172 | 12.157 | 12.588 | 3.10x* |
| rustPlatform | transitive-dependency.check | 10 | 9.759 | 9.695 | 0.142 | 9.629 | 10.011 | 2.43x* |
