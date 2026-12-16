use serde_json::{Value, json};

pub(crate) fn delta(base: &Value, end: &Value) -> Result<Value, String> {
    let diff = |key: &str| {
        let read = |v: &Value| v.pointer(key).and_then(Value::as_u64);
        read(end)
            .zip(read(base))
            .and_then(|(a, b)| a.checked_sub(b))
            .ok_or_else(|| format!("invalid counter {key}"))
    };
    Ok(json!({
        "thunks": diff("/nrThunks")?,
        "allocated_bytes": diff("/gc/totalBytes")?,
        "function_calls": diff("/nrFunctionCalls")?,
        "cpu_seconds": end["cpuTime"].as_f64().ok_or("missing cpuTime")?,
    }))
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-EVAL-040"))]
fn fork_cost_uses_child_cpu_and_subtracts_inherited_counters() {
    let base = json!({"nrThunks":30,"nrFunctionCalls":20,"gc":{"totalBytes":100},"cpuTime":2.0});
    let end = json!({"nrThunks":35,"nrFunctionCalls":23,"gc":{"totalBytes":142},"cpuTime":0.25});
    assert_eq!(
        delta(&base, &end).unwrap(),
        json!({
            "thunks":5, "function_calls":3, "allocated_bytes":42, "cpu_seconds":0.25
        })
    );
    assert!(delta(&end, &base).is_err());
    assert!(delta(&base, &Value::Null).is_err());
}
