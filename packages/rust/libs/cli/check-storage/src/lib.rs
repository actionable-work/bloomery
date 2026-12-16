pub mod decisions;
pub mod store;

/// Retained runs are immutable. Project older artifacts on read and write
/// only TOML for new runs and mutable history.
mod artifact {
    use serde_json::Value;
    use std::io;
    use std::path::{Path, PathBuf};

    pub fn existing(path: PathBuf) -> PathBuf {
        if !path.exists() && path.with_extension("json").exists() {
            return path.with_extension("json");
        }
        path
    }

    // Preserve explicit nulls in public reports. Escape the marker itself
    // so a user-supplied test name or message can never become null.
    fn transform(value: &mut Value, writing: bool) {
        match value {
            Value::Array(rows) => rows.iter_mut().for_each(|v| transform(v, writing)),
            Value::Object(map) => map.values_mut().for_each(|v| transform(v, writing)),
            Value::Null if writing => *value = "~".into(),
            Value::String(s) if writing && s.starts_with('~') => s.insert(0, '~'),
            Value::String(s) if !writing && s == "~" => *value = Value::Null,
            Value::String(s) if !writing && s.starts_with("~~") => {
                s.remove(0);
            }
            _ => {}
        }
    }

    pub fn encode(mut value: Value) -> io::Result<Vec<u8>> {
        transform(&mut value, true);
        toml::to_string(&std::collections::BTreeMap::from([("data", value)]))
            .map(String::into_bytes)
            .map_err(io::Error::other)
    }

    pub fn read(path: &Path) -> io::Result<Value> {
        let path = existing(path.to_owned());
        let bytes = std::fs::read(&path)?;
        if path.extension().is_some_and(|ext| ext == "json") {
            return Ok(serde_json::from_slice(&bytes)?);
        }
        let mut doc: Value = toml::from_slice(&bytes).map_err(io::Error::other)?;
        let data = doc
            .get_mut("data")
            .ok_or_else(|| io::Error::other("missing retained data"))?;
        transform(data, false);
        Ok(data.take())
    }

    pub fn rows(path: &Path) -> io::Result<Vec<Value>> {
        match read(path)? {
            Value::Array(rows) => Ok(rows),
            _ => Err(io::Error::other("expected retained rows")),
        }
    }
}
