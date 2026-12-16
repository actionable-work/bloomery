use super::{RunStore, private_open_options, write_private_file};
use std::collections::BTreeSet;
use std::{fs, io};

const LIMIT: usize = 4096;

impl RunStore {
    pub fn cutoff_keys(&self) -> io::Result<Vec<String>> {
        let path = self.namespace.join("cutoff-v1");
        match fs::metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Ok(m) if m.len() <= 65 * LIMIT as u64 => {}
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "oversized cutoff cache",
                ));
            }
            Err(e) => return Err(e),
        }
        let text = fs::read_to_string(path)?;
        if text
            .lines()
            .any(|key| key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid cutoff cache",
            ));
        }
        Ok(text.lines().map(str::to_owned).collect())
    }

    pub fn record_cutoff(&self, keys: &BTreeSet<String>) -> io::Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        let lock = private_open_options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(self.namespace.join("cutoff.lock"))?;
        lock.lock()?;
        let mut entries = match self.cutoff_keys() {
            Err(e) if e.kind() == io::ErrorKind::InvalidData => Vec::new(),
            result => result?,
        };
        entries.retain(|k| !keys.contains(k));
        entries.extend(keys.iter().cloned());
        let start = entries.len().saturating_sub(LIMIT);
        let tmp = self.namespace.join("cutoff.tmp");
        write_private_file(&tmp, entries[start..].join("\n").as_bytes())?;
        fs::rename(tmp, self.namespace.join("cutoff-v1"))
    }
}
