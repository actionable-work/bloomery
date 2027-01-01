use super::{CancellationToken, CheckPlan, NixCli};
use bloomery_daemon_client::protocol::EvalKind;
use bloomery_nix::cutoff::Resolver;
use bloomery_nix_cutoff::cutoff;
use std::path::Path;

impl NixCli {
    pub(super) fn compute_cutoffs(
        &self,
        root: &Path,
        links: &Path,
        tasks: &[(&String, &CheckPlan)],
        cancel: &CancellationToken,
    ) -> Result<Vec<Result<String, String>>, String> {
        let canceled = || cancel.is_canceled();
        let resolver = Resolver {
            root,
            links,
            nix: &self.executable,
            store: &self.store_executable,
            canceled: &canceled,
        };
        let checks = tasks
            .iter()
            .map(|(_, plan)| {
                (
                    plan.derivation.as_deref().unwrap_or_default(),
                    plan.cutoff.as_deref().unwrap_or_default(),
                )
            })
            .collect::<Vec<_>>();
        let lease = self
            .leases
            .eval(EvalKind::Cutoff, &canceled)
            .ok_or("cutoff canceled")?;
        let data = resolver.show(&checks)?;
        drop(lease);
        let boundaries = resolver.resolve(&data, &checks, |missing, unbuilt| {
            self.leases.build_shared(unbuilt, canceled, |link, jobs| {
                resolver.build(missing, link, self.limits(root, jobs))
            })
        })?;
        Ok(tasks
            .iter()
            .zip(boundaries)
            .map(|((id, plan), hashes)| {
                let system = id.split(':').nth(1).ok_or("missing system")?;
                let drv = plan.derivation.as_deref().ok_or("missing check path")?;
                cutoff::key(
                    system,
                    id,
                    drv.trim_start_matches("/nix/store/"),
                    &data["derivations"],
                    &hashes?,
                )
            })
            .collect())
    }
}
