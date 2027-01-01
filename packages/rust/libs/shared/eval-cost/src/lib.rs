//! Evaluation measurements and cache values.
use std::{fs, path::Path};

#[derive(Clone, Copy, Default, Debug)]
pub struct EvalCost {
    pub thunks: u64,
    pub bytes: u64,
    pub cpu_ms: u64,
}

impl EvalCost {
    pub fn read(stats: &Path) -> Result<Self, String> {
        let bytes = fs::read(stats).map_err(|e| format!("cannot read NIX_SHOW_STATS_PATH: {e}"))?;
        let data: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        Ok(EvalCost {
            thunks: data["nrThunks"].as_u64().ok_or("missing Nix nrThunks")?,
            bytes: data["gc"]["totalBytes"]
                .as_u64()
                .ok_or("missing Nix gc.totalBytes")?,
            cpu_ms: (data["cpuTime"]
                .as_f64()
                .or_else(|| data["time"]["cpu"].as_f64())
                .ok_or("missing Nix CPU time")?
                * 1000.0)
                .round() as u64,
        })
    }

    pub fn marginal(self, common: Self) -> Self {
        Self {
            thunks: self.thunks.saturating_sub(common.thunks),
            bytes: self.bytes.saturating_sub(common.bytes),
            cpu_ms: self.cpu_ms.saturating_sub(common.cpu_ms),
        }
    }
}

impl EvalCost {
    pub fn metrics(self) -> serde_json::Value {
        serde_json::json!({"thunks":self.thunks,"allocated_bytes":self.bytes,"cpu_ms":self.cpu_ms})
    }

    pub fn cached(row: &serde_json::Value, inputs: &str) -> Option<Self> {
        if row.as_object()?.len() != 4 || row["inputs"] != inputs {
            return None;
        }
        Some(Self {
            thunks: row["thunks"].as_u64()?,
            bytes: row["allocated_bytes"].as_u64()?,
            cpu_ms: row["cpu_ms"].as_u64()?,
        })
    }
}
