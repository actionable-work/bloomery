type HuntPlan = (String, u64, String, String);

use super::*;

impl NixCli {
    pub(super) fn hunt_plans(
        &self,
        root: &Path,
        system: &str,
        attributes: &[&str],
        first: u64,
        repeat: u32,
    ) -> Result<Vec<HuntPlan>, String> {
        let policy = self.ifd.for_root(root);
        let mut plans = Vec::new();
        for allowed in [false, true] {
            let group: Vec<_> = attributes
                .iter()
                .copied()
                .filter(|name| policy.checks.contains(*name) == allowed)
                .collect();
            if group.is_empty() {
                continue;
            }
            let mut args = eval_base_args();
            args.extend([
                "--json".into(),
                format!(".#checks.{system}").into(),
                "--apply".into(),
                hunt_expression(&group, first, repeat).into(),
            ]);
            let _projection = input::projection(&mut args)?;
            let bytes = self.variant_plan(root, &args, "hunt planning", allowed)?;
            plans.extend(
                serde_json::from_slice::<Vec<(String, u64, String, String)>>(&bytes)
                    .map_err(|e| e.to_string())?,
            );
        }
        Ok(plans)
    }

    pub(super) fn variant_plan(
        &self,
        root: &Path,
        args: &[OsString],
        operation: &str,
        allowed: bool,
    ) -> Result<Vec<u8>, String> {
        let args = self.source.installables(&self.executable, root, args);
        let output = self
            .guard_read(
                Command::new(&self.executable).current_dir(root).args(args),
                root,
                allowed,
            )
            .output()
            .map_err(|e| nix_start_error(operation, e))?;
        if !output.status.success() {
            return Err(catalog_failure(operation, &output));
        }
        Ok(output.stdout)
    }
}

pub(super) fn plan(
    system: &str,
    request: &PlanRequest<'_>,
    has_formatter: bool,
    policy: &bloomery_config_model::config::EvaluationPolicy,
    evaluate: impl Fn(&[OsString], &str, bool) -> Result<Output, String>,
    forget: impl Fn(bool, &[u8]) -> bool,
) -> Result<PlannedSystem, String> {
    let mut planned = PlannedSystem::default();
    let exempt = |name: &String| !policy.workspace && policy.checks.contains(name);
    for allowed in [false, true] {
        let names = request
            .attributes
            .iter()
            .filter(|name| exempt(name) == allowed)
            .filter(|name| !has_formatter || *name != TREEFMT_CHECK_ATTRIBUTE)
            .cloned()
            .collect::<Vec<_>>();
        if names.is_empty() {
            continue;
        }
        if request.catalog.recorded.is_some() && request.complete() {
            let (target, fallback) = plan_outputs(policy, request, allowed);
            let (output, fallback_used) = record_output(
                system,
                target,
                fallback,
                |args| evaluate(args, PLAN_RECORD.operation, allowed),
                |stderr| forget(allowed, stderr),
            )?;
            planned.uncached |= fallback_used;
            if let Some((old, group)) = recorded(system, output, fallback_used, &names, &evaluate)?
            {
                planned.legacy |= old;
                planned.plans.extend(group.into_iter().filter(|p| {
                    request.attributes.contains(&p.attribute) && exempt(&p.attribute) == allowed
                }));
                continue;
            }
            planned.uncached = true;
        }
        let (old, group) = project(system, &names, allowed, &evaluate)?;
        planned.legacy |= old;
        planned.plans.extend(group);
    }
    Ok(planned)
}

type Record = (bool, Vec<CheckPlan>);

fn recorded(
    system: &str,
    output: Output,
    fallback_used: bool,
    names: &[String],
    evaluate: impl Fn(&[OsString], &str, bool) -> Result<Output, String>,
) -> Result<Option<Record>, String> {
    if output.status.success() {
        let value = parse_record(&output.stdout, PLAN_RECORD.field)?;
        return parse_plan(&value).map(Some);
    }
    // An older library may lack the split record or the check context.
    // Inspect the original trace before shortening unrelated errors.
    if missing_flake_attribute(&output.stderr) {
        return Ok(None);
    }
    if diagnostic(&output.stderr, fallback_used).is_some()
        && !String::from_utf8_lossy(&output.stderr).contains("Bloomery check ")
    {
        // Replay for attribution only. A successful projection cannot
        // invalidate the original rejection of the recorded plan.
        let mut args = plan_args(system, names);
        let _projection = input::projection(&mut args)?;
        let replay = evaluate(&args, "check catalog evaluation", false)?;
        if let Some(message) = diagnostic(&replay.stderr, fallback_used) {
            return Err(message);
        }
    }
    Err(record_failure(
        PLAN_RECORD.operation,
        &output,
        fallback_used,
    ))
}

fn plan_outputs(
    policy: &bloomery_config_model::config::EvaluationPolicy,
    request: &PlanRequest<'_>,
    allowed: bool,
) -> (&'static str, Option<&'static str>) {
    if policy.workspace {
        return (PLAN_RECORD.output, None);
    }
    if allowed {
        return ("bloomeryExemptPlan", None);
    }
    let fallback = request
        .attributes
        .is_disjoint(&policy.checks)
        .then_some(PLAN_RECORD.output);
    ("bloomeryStrictPlan", fallback)
}

fn project(
    system: &str,
    names: &[String],
    allowed: bool,
    evaluate: impl Fn(&[OsString], &str, bool) -> Result<Output, String>,
) -> Result<Record, String> {
    let mut args = plan_args(system, names);
    let _projection = input::projection(&mut args)?;
    let operation = "check catalog evaluation";
    let output = evaluate(&args, operation, allowed)?;
    if !output.status.success() {
        return Err(catalog_failure(operation, &output));
    }
    let value: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("Nix returned invalid check catalog JSON: {error}"))?;
    parse_plan(&value)
}
