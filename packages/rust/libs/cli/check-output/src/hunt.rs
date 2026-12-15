use bloomery_check_support::model::HuntVariant;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default)]
struct Counts {
    passes: usize,
    failures: Vec<u64>,
}

#[derive(Default)]
pub struct Report {
    tests: BTreeMap<(String, String, String, String), Counts>,
    pub failed: Vec<Value>,
}

impl Report {
    pub fn record(&mut self, variant: &HuntVariant, log: &[u8]) {
        let HuntVariant {
            check,
            seed,
            derivation,
            passed,
        } = variant;
        if !passed {
            let quoted = check.replace('\'', "'\\''");
            let replay =
                format!("bloomery check flakes --repeat 1 --check '{quoted}' --seed {seed}");
            self.failed
                .push(json!({"check":check,"seed":seed,"derivation":derivation,"replay":replay}));
        }
        for line in String::from_utf8_lossy(log).lines() {
            let Some(record) = line.strip_prefix("@bloomery-test ") else {
                continue;
            };
            let Ok(row) = serde_json::from_str::<Value>(record) else {
                continue;
            };
            let (Some(kind), Some(binary), Some(test)) = (
                row["kind"].as_str(),
                row["binary"].as_str(),
                row["test"].as_str(),
            ) else {
                continue;
            };
            let key = (check.clone(), kind.into(), binary.into(), test.into());
            match row["status"].as_str() {
                Some("ok") => self.tests.entry(key).or_default().passes += 1,
                Some("failed") => self.tests.entry(key).or_default().failures.push(*seed),
                _ => {}
            }
        }
    }

    pub fn rows(&self, first: u64) -> Vec<Value> {
        self.tests.iter().map(|((check,kind,source,test),counts)|json!({
            "check":check,"kind":kind,"source":source,"test":test,"first_seed":first,
            "passes":counts.passes,"failures":counts.failures.len(),"failed_seeds":counts.failures
        })).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-FLAKE-010"))]
    fn counts_observed_outcomes_and_replays_the_failed_variant() {
        let mut report = Report::default();
        for (seed, status) in [(1, "ok"), (2, "failed"), (3, "ignored")] {
            let variant = HuntVariant {
                check: "nix:host:crate:test".into(),
                seed,
                derivation: format!("{seed}.drv"),
                passed: status != "failed",
            };
            let row = json!({"kind":"unit","binary":"bin","test":"race","status":status});
            report.record(&variant, format!("@bloomery-test {row}\n").as_bytes());
        }
        let rows = report.rows(1);
        assert_eq!(rows[0]["passes"], 1);
        assert_eq!(rows[0]["failures"], 1);
        assert_eq!(rows[0]["failed_seeds"], json!([2]));
        assert_eq!(
            report.failed[0]["replay"],
            "bloomery check flakes --repeat 1 --check 'nix:host:crate:test' --seed 2"
        );
    }
}
