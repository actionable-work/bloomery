//! This tool builds the scripts of serde and serde_json themselves. Keep it std-only.
use std::collections::BTreeMap;
use std::env::{args, var};
use std::error::Error;
use std::fmt::Write;
use std::process::{Command, Stdio};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn normalized(name: &str) -> String {
    name.to_ascii_uppercase().replace('-', "_")
}

fn compile() -> Result<()> {
    let status = Command::new(var("BUILD_RUSTC")?)
        .env("CARGO_CRATE_NAME", "build_script_build")
        .args(args().skip(1))
        .args([
            "--crate-name",
            "build_script_build",
            "--crate-type",
            "bin",
            "-o",
            "build_script_build",
        ])
        .status()?;
    if !status.success() {
        return Err(format!("build script compilation failed ({status})").into());
    }
    Ok(())
}

fn configure(script: &mut Command) -> Result<()> {
    let mut cfg = BTreeMap::<String, Vec<String>>::new();
    let flags = var("CARGO_ENCODED_RUSTFLAGS")?;
    let output = Command::new(var("RUSTC")?)
        .args(["--print", "cfg", "--target", &var("TARGET")?])
        .args(flags.split('\x1f').filter(|s| !s.is_empty()))
        .output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    for line in std::str::from_utf8(&output.stdout)?.lines() {
        let (key, value) = line.split_once('=').unwrap_or((line, ""));
        if !matches!(key, "debug_assertions" | "test" | "proc_macro") {
            cfg.entry(normalized(key))
                .or_default()
                .push(value.trim_matches('"').into());
        }
    }
    for (key, values) in cfg {
        script.env(format!("CARGO_CFG_{key}"), values.join(","));
    }
    for feature in var("ACTIVE_FEATURES")?.split_whitespace() {
        script.env(format!("CARGO_FEATURE_{}", normalized(feature)), "1");
    }
    script.env(
        "NUM_JOBS",
        var("NIX_BUILD_CORES").unwrap_or_else(|_| "1".into()),
    );
    Ok(())
}

// The wire format contains only strings, arrays and fixed field names.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\0'..='\x1f' => write!(out, "\\u{:04x}", c as u32).unwrap(),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn strings(values: &[String]) -> String {
    values
        .iter()
        .map(|s| quote(s))
        .collect::<Vec<_>>()
        .join(",")
}

#[derive(Default)]
struct Directives {
    flags: Vec<String>,
    links: Vec<String>,
    env: Vec<String>,
    metadata: Vec<String>,
    errors: bool,
}

impl Directives {
    fn flag(&mut self, scope: &str, flag: &str, value: &str) {
        self.flags.push(format!(
            r#"{{"scope":{},"args":[{},{}]}}"#,
            quote(scope),
            quote(flag),
            quote(value)
        ));
    }

    fn native(&mut self, flag: &str, value: &str, out: &str) {
        self.flag("all", flag, value);
        self.links.push(flag.into());
        self.links.push(if flag == "-L" {
            value.replace(out, "_deps")
        } else {
            value.into()
        });
    }

    fn legacy_flags(&mut self, value: &str, out: &str) -> Result<()> {
        let mut words = value.split_whitespace();
        while let Some(word) = words.next() {
            let Some(flag) = word.get(..2).filter(|f| matches!(*f, "-l" | "-L")) else {
                return Err(format!("unsupported rustc-flags argument {word}").into());
            };
            let arg = if word.len() == 2 {
                words.next().ok_or("missing rustc-flags value")?
            } else {
                &word[2..]
            };
            self.native(flag, arg, out);
        }
        Ok(())
    }

    fn metadata(&mut self, links: &str, key: &str, val: &str) {
        if !links.is_empty() {
            self.metadata.push(format!(
                "DEP_{}_{}={val}",
                normalized(links),
                normalized(key)
            ));
        }
    }

    fn parse(&mut self, stdout: &str, links: &str, out: &str) -> Result<()> {
        for line in stdout.lines() {
            let Some(raw) = line.trim_end().strip_prefix("cargo:") else {
                continue;
            };
            let modern = raw.starts_with(':');
            let Some((key, value)) = raw.trim_start_matches(':').split_once('=') else {
                eprintln!("warning: malformed directive {line}");
                continue;
            };
            if line.contains('\0') {
                return Err("NUL in build script directive".into());
            }
            match key {
                "rerun-if-changed" | "rerun-if-env-changed" => (),
                "warning" => eprintln!("warning: {value}"),
                "error" => {
                    eprintln!("error: {value}");
                    self.errors = true;
                }
                "rustc-cfg" => self.flag("all", "--cfg", value),
                "rustc-check-cfg" => self.flag("all", "--check-cfg", value),
                "rustc-env" => {
                    if !value.contains('=') {
                        return Err("expected rustc-env=KEY=VALUE".into());
                    }
                    self.env.push(value.into());
                }
                "rustc-link-lib" => self.native("-l", value, out),
                "rustc-link-search" => self.native("-L", value, out),
                "rustc-flags" => self.legacy_flags(value, out)?,
                "rustc-link-arg-bin" => {
                    let (bin, arg) = value.split_once('=').ok_or("expected BIN=FLAG")?;
                    self.flag(&format!("bin:{bin}"), "-C", &format!("link-arg={arg}"));
                }
                "rustc-link-arg"
                | "rustc-link-arg-cdylib"
                | "rustc-cdylib-link-arg"
                | "rustc-link-arg-bins"
                | "rustc-link-arg-tests"
                | "rustc-link-arg-examples"
                | "rustc-link-arg-benches" => {
                    let scope = match key {
                        "rustc-link-arg" => "link",
                        "rustc-cdylib-link-arg" => "cdylib",
                        _ => key.trim_start_matches("rustc-link-arg-"),
                    };
                    self.flag(scope, "-C", &format!("link-arg={value}"));
                }
                "metadata" => {
                    let (name, val) = value.split_once('=').ok_or("expected metadata=KEY=VALUE")?;
                    self.metadata(links, name, val);
                }
                _ if !modern && !links.is_empty() => self.metadata(links, key, value),
                _ => eprintln!("warning: unknown build script directive {key}"),
            }
        }
        if self.errors {
            return Err("build script emitted errors".into());
        }
        Ok(())
    }

    fn emit(&self) {
        println!(
            r#"{{"version":1,"flags":[{}],"links":[{}],"env":[{}],"metadata":[{}]}}"#,
            self.flags.join(","),
            strings(&self.links),
            strings(&self.env),
            strings(&self.metadata)
        );
    }
}

fn main() -> Result<()> {
    compile()?;
    let mut script = Command::new("./build_script_build");
    configure(&mut script)?;
    let output = script
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        return Err(format!(
            "Build script for {} failed ({}):\n{stdout}",
            var("CARGO_PKG_NAME")?,
            output.status
        )
        .into());
    }
    let mut result = Directives::default();
    result.parse(
        &stdout,
        &var("CARGO_MANIFEST_LINKS").unwrap_or_default(),
        &var("OUT_DIR")?,
    )?;
    result.emit();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-SCRIPTS-006"))]
    fn link_arguments_keep_scope_and_order() {
        let mut output = Directives::default();
        output
            .parse(
                "cargo:rustc-link-arg=first\n\
             cargo::rustc-link-arg-bin=one=-Wl,a=b\n\
             cargo:rustc-link-arg-bins=b\n\
             cargo::rustc-link-arg-tests=t\n\
             cargo:rustc-link-arg-examples=e\n\
             cargo::rustc-link-arg-benches=h\n\
             cargo:rustc-cdylib-link-arg=c\n\
             cargo::rustc-link-arg-cdylib=d",
                "",
                "/out",
            )
            .unwrap();
        let expected = [
            ("link", "first"),
            ("bin:one", "-Wl,a=b"),
            ("bins", "b"),
            ("tests", "t"),
            ("examples", "e"),
            ("benches", "h"),
            ("cdylib", "c"),
            ("cdylib", "d"),
        ];
        assert_eq!(
            output.flags,
            expected.map(|(scope, arg)| format!(
                r#"{{"scope":"{scope}","args":["-C","link-arg={arg}"]}}"#
            ))
        );
        assert!(output.links.is_empty());
    }

    #[test]
    #[cfg_attr(any(), bloomery("NIXLIB-GRAPH-SCRIPTS-004"))]
    fn only_metadata_is_exported() {
        let mut output = Directives::default();
        output
            .parse(
                "cargo:rerun-if-changed=source\n\
             cargo::rerun-if-env-changed=HOME\n\
             cargo::metadata=first-key=a=b\n\
             cargo:key=literal $HOME\n\
             cargo::unknown=ignored\n\
             cargo:rustc-flags=-Lnative=/out/lib -l foo",
                "a-b",
                "/out",
            )
            .unwrap();
        assert_eq!(
            output.metadata,
            ["DEP_A_B_FIRST_KEY=a=b", "DEP_A_B_KEY=literal $HOME"]
        );
        assert_eq!(output.links, ["-L", "native=_deps/lib", "-l", "foo"]);
        assert!(output.legacy_flags("--cfg invalid", "/out").is_err());
    }
}
