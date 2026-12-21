use super::{
    CancellationToken, CheckPlan, NixCli, batch_build_args, catalog_failure, valid_derivation_path,
};
use bloomery_check::cutoff;
use bloomery_daemon_client::protocol::EvalKind;
use serde_json::Value;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

impl NixCli {
    pub(super) fn compute_cutoff(
        &self,
        root: &Path,
        link: &Path,
        id: &str,
        plan: &CheckPlan,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let run = |mut args: Vec<OsString>| {
            let input = bloomery_nix::installable_input(&mut args)?;
            let mut command = Command::new(&self.executable);
            command.current_dir(root).args(args);
            let output = bloomery_nix::cancellable_input_output(&mut command, input, || {
                cancel.is_canceled()
            })
            .map_err(|e| e.to_string())?;
            if !output.status.success() {
                return Err(catalog_failure("output cutoff", &output));
            }
            Ok(output.stdout)
        };
        let inputs = plan.cutoff.as_ref().ok_or("missing cutoff inputs")?;
        let drv = plan.derivation.as_deref().ok_or("missing check path")?;
        if inputs.is_empty() || inputs.iter().any(|d| !valid_derivation_path(d) || d == drv) {
            return Err("expected a nonempty list of cutoff package derivations".into());
        }
        let canceled = || cancel.is_canceled();
        let lease = (self.leases.eval(EvalKind::Cutoff, &canceled)).ok_or("cutoff canceled")?;
        let shown = run(vec![
            "derivation".into(),
            "show".into(),
            "--recursive".into(),
            drv.into(),
        ])?;
        drop(lease);
        let data: Value = serde_json::from_slice(&shown).map_err(|e| e.to_string())?;
        drop(shown);
        let graph = &data["derivations"];
        bloomery_nix::cutoff::require_sandbox(graph)?;
        let unbuilt = bloomery_nix::plan_metadata(&data)
            .ok()
            .and_then(|metadata| {
                super::unbuilt_closure(inputs.iter(), &metadata.dependencies, &metadata.outputs)
            });
        let (lease, jobs) = self
            .leases
            .build(unbuilt, &|| cancel.is_canceled())
            .ok_or("cutoff build canceled")?;
        run(batch_build_args(
            inputs,
            true,
            Some(link),
            self.limits(root, jobs),
        ))?;
        drop(lease);
        let paths = bloomery_nix::cutoff::output_hashes(graph, inputs, run)?;
        let system = id.split(':').nth(1).ok_or("missing system")?;
        cutoff::key(
            system,
            id,
            drv.trim_start_matches("/nix/store/"),
            graph,
            &paths,
        )
    }
}
