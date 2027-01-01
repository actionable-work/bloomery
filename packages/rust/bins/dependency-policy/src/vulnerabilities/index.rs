use super::{Advisory, Entry, crates_io};
use std::{collections::HashSet, fs, path::Path};

fn error(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    |e| format!("{}: {e}", path.display())
}

fn read_record(path: &Path) -> Result<Advisory, String> {
    let text = fs::read_to_string(path).map_err(error(path))?;
    let record =
        Advisory::parse(&text).map_err(|e| format!("RustSec advisory '{}' {e}", path.display()))?;
    if path.file_stem() != Some(record.id.as_ref()) {
        return Err(format!(
            "{}: advisory ID differs from filename",
            path.display()
        ));
    }
    Ok(record)
}

fn visit(dir: &Path, root: &Path, records: &mut Vec<Advisory>) -> Result<(), String> {
    let mut files = fs::read_dir(dir)
        .map_err(error(dir))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(error(dir))?;
    files.sort_by_key(|file| file.file_name());
    for file in files {
        let path = file.path();
        let kind = file.file_type().map_err(error(&path))?;
        if kind.is_dir() {
            visit(&path, root, records)?;
        } else if !kind.is_file() {
            // Skipping a linked folder would lose its advisories.
            return Err(format!(
                "{}: expected a directory or a regular file",
                path.display()
            ));
        } else if is_advisory(root, &path) {
            let mut record = read_record(&path)?;
            record.toolchain = path.starts_with(root.join("rust"));
            records.push(record);
        }
    }
    Ok(())
}

fn is_advisory(root: &Path, path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.ends_with(".md")
        && (name.starts_with("RUSTSEC-")
            || path.starts_with(root.join("rust"))
            || path.starts_with(root.join("crates")))
}

pub(super) fn load(root: &Path) -> Result<Vec<Advisory>, String> {
    let mut records = vec![];
    visit(root, root, &mut records)?;
    if records.is_empty() {
        return Err(format!("{}: no RustSec advisories", root.display()));
    }
    Ok(records)
}

// A TSV key lets each member skip unrelated JSON without deserializing it.
// JSON escapes tabs and newlines in the advisory's free-form fields.
pub(crate) fn prepare(root: &Path, out: &Path) -> Result<(), String> {
    let mut index = Vec::new();
    for record in load(root)? {
        index.extend_from_slice(record.package.as_bytes());
        index.push(b'\t');
        serde_json::to_writer(&mut index, &record).map_err(|e| e.to_string())?;
        index.push(b'\n');
    }
    fs::write(out, index).map_err(error(out))
}

pub(super) fn candidates(path: &Path, entries: &[Entry]) -> Result<Vec<Advisory>, String> {
    let index = fs::read_to_string(path).map_err(error(path))?;
    let wanted: HashSet<_> = entries
        .iter()
        .filter(|e| crates_io(e.source.as_deref()))
        .map(|e| e.name.as_str())
        .collect();
    let mut records = vec![];
    for row in index.lines() {
        let (name, json) = row
            .split_once('\t')
            .ok_or_else(|| format!("{}: invalid RustSec index", path.display()))?;
        if wanted.contains(name) {
            records
                .push(serde_json::from_str(json).map_err(|e| format!("{}: {e}", path.display()))?);
        }
    }
    Ok(records)
}
