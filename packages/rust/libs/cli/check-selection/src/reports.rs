//! Assemble independent health report tables after the check workers finish.
use bloomery_check_storage::store::{RunAllocation, encode_artifact};
use serde_json::Value;
use std::io;

pub fn retain_health_report(
    allocation: &RunAllocation,
    report: Option<Value>,
    jobs: usize,
    operational_error: &mut Option<String>,
) -> bool {
    let Some(report) = report else {
        return true;
    };
    let result = encode_health(report, jobs)
        .map_err(|error| format!("unable to serialize health report: {error}"))
        .and_then(|bytes| allocation.retain_health_report(&bytes));
    if let Err(error) = result {
        operational_error.get_or_insert(error);
        return false;
    }
    true
}

fn partitions(count: usize, jobs: usize) -> usize {
    jobs.min(count / 16).clamp(1, 8)
}

fn encode_health(mut report: Value, jobs: usize) -> io::Result<Vec<u8>> {
    let count = report["crates"].as_array().map_or(0, Vec::len);
    let workers = partitions(count, jobs);
    if workers == 1 {
        return encode_artifact(report);
    }

    // Each [[data.crates]] table owns all of its subtables. Keep the two
    // following tables after the groups to match the serial document order.
    let fields = report.as_object_mut().unwrap();
    let Value::Array(crates) = fields.remove("crates").unwrap() else {
        unreachable!()
    };
    let mut footer = Value::Null;
    for key in ["policy", "workspace"] {
        if let Some(value) = fields.remove(key) {
            footer[key] = value;
        }
    }
    let mut bytes = encode_artifact(report)?;
    let group_size = count.div_ceil(workers);
    let mut crates = crates.into_iter();
    std::thread::scope(|scope| -> io::Result<()> {
        let mut groups = Vec::new();
        while crates.len() > 0 {
            let mut part = Value::Null;
            part["crates"] = Value::Array(crates.by_ref().take(group_size).collect());
            groups.push(
                std::thread::Builder::new().spawn_scoped(scope, move || encode_artifact(part))?,
            );
        }
        for group in groups {
            let encoded = group
                .join()
                .map_err(|_| io::Error::other("health encoder panicked"))??;
            bytes.push(b'\n');
            bytes.extend(encoded);
        }
        Ok(())
    })?;
    if !footer.is_null() {
        bytes.push(b'\n');
        bytes.extend(encode_artifact(footer)?);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[cfg_attr(any(), bloomery("CLI-CHECK-HEALTH-055"))]
    fn parallel_health_groups_preserve_the_complete_document() {
        assert_eq!(partitions(12, 8), 1);
        assert_eq!(partitions(101, 3), 3);
        assert_eq!(partitions(1000, 32), 8);
        let crates = (0..101)
            .map(|i| {
                json!({
                    "manifest_path": format!("crate-{i}/Cargo.toml"),
                    "callables": [{"identity":"~test","start":{"line": i},"end":{"line":i+1}}],
                    "score_hundredths": null,
                    "duplication": {"ranges":[{"start":i}]}
                })
            })
            .collect::<Vec<_>>();
        let report = json!({
            "schema_version":1, "workspace_delta_hundredths":null,
            "crate_comparisons":[{"name":"~"}], "crates":crates,
            "added_crates":["first","last"], "removed_crates":[],
            "policy":{"selection":{"manifest":"Cargo.toml","members":null}},
            "workspace":{"total_sloc":456}
        });
        let expected = encode_artifact(report.clone()).unwrap();
        for slots in [1, 2, 3, 8] {
            let actual = encode_health(report.clone(), slots).unwrap();
            assert_eq!(
                std::str::from_utf8(&actual).unwrap(),
                std::str::from_utf8(&expected).unwrap()
            );
        }
    }
}
