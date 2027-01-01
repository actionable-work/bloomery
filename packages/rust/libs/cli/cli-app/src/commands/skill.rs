use crate::{emit_json, output, report_runtime_error};
use serde_json::json;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const SKILLS: &[(&str, &str)] = &[
    ("bloomery-checks", include_str!("skill/checks.md")),
    ("bloomery-nix-checks", include_str!("skill/nix-checks.md")),
    ("bloomery-specs", include_str!("skill/specs.md")),
    ("bloomery-testing", include_str!("skill/testing.md")),
    ("bloomery-workspace", include_str!("skill/workspace.md")),
];

pub(crate) fn run(
    root: &Path,
    out: Option<&Path>,
    force: bool,
    json_mode: bool,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> ExitCode {
    let paths = match out.map(|dir| export(&root.join(dir), force)).transpose() {
        Ok(paths) => paths,
        Err(error) => return report_runtime_error("skill", &error, json_mode, stdout, stderr),
    };
    if json_mode {
        let result = match paths {
            Some(paths) => {
                json!({"paths": paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>()})
            }
            None => {
                let skills = SKILLS
                    .iter()
                    .map(|(name, text)| json!({"name": name, "content": text}))
                    .collect::<Vec<_>>();
                json!({"skills": skills})
            }
        };
        let document = output::success_envelope(
            "skill",
            Some("export"),
            output::Status::Succeeded,
            result,
            vec![],
        );
        return emit_json(stdout, stderr, &document, "skill export")
            .err()
            .unwrap_or(ExitCode::SUCCESS);
    }
    if paths.is_none() {
        for (_, text) in SKILLS {
            if let Err(error) = stdout.write_all(text.as_bytes()) {
                return report_runtime_error("skill", &error.to_string(), false, stdout, stderr);
            }
        }
    }
    ExitCode::SUCCESS
}

fn file_type(path: &Path) -> Result<Option<fs::FileType>, String> {
    match path.symlink_metadata() {
        Ok(metadata) => Ok(Some(metadata.file_type())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn destination(out: &Path, name: &str, force: bool) -> Result<PathBuf, String> {
    let dir = out.join(name);
    if file_type(&dir)?.is_some_and(|kind| !kind.is_dir()) {
        return Err(format!(
            "Expected a directory at {} (no symlinks)",
            dir.display()
        ));
    }
    let path = dir.join("SKILL.md");
    if let Some(kind) = file_type(&path)? {
        if !kind.is_file() {
            return Err(format!(
                "Refusing to replace non-regular file {}",
                path.display()
            ));
        }
        if !force {
            return Err(format!(
                "{} already exists. Use --force to replace it.",
                path.display()
            ));
        }
    }
    Ok(path)
}

fn export(out: &Path, force: bool) -> Result<Vec<PathBuf>, String> {
    let paths = SKILLS
        .iter()
        .map(|(name, _)| destination(out, name, force))
        .collect::<Result<Vec<_>, _>>()?;
    for (path, (_, text)) in paths.iter().zip(SKILLS) {
        write_document(path, text, force)
            .map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(paths)
}

fn write_document(path: &Path, text: &str, force: bool) -> io::Result<()> {
    let dir = path.parent().expect("skill directory");
    fs::create_dir_all(dir)?;
    if !force {
        return fs::File::create_new(path)?.write_all(text.as_bytes());
    }
    // Replace the directory entry only after the new content is complete.
    let temp = dir.join(format!(".SKILL.md.{}", std::process::id()));
    let mut file = fs::File::create_new(&temp)?;
    let result = file
        .write_all(text.as_bytes())
        .and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests;
