use super::{Leases, unbuilt_closure};
use std::collections::BTreeMap;

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-CLIENT-022"))]
fn one_package_requests_its_missing_closure_up_to_jobs() {
    let root = String::from("package");
    let mut graph: BTreeMap<_, _> = (1..40).map(|n| (n.to_string(), Vec::new())).collect();
    graph.insert(root.clone(), graph.keys().cloned().collect());
    let outputs = graph
        .keys()
        .map(|drv| (drv.clone(), vec![format!("/nix/store/missing-{drv}")]))
        .collect();
    let count = unbuilt_closure(std::iter::once(&root), &graph, &outputs);
    assert_eq!(count, Some(40));
    for jobs in [16, 64] {
        let leases = Leases::new(Default::default(), Some(jobs));
        assert_eq!(
            leases.build(count, &|| false).unwrap().0.slots(),
            Some(jobs.min(40))
        );
        assert_eq!(leases.build(None, &|| false).unwrap().0.slots(), Some(jobs));
    }
    graph.remove("1");
    assert_eq!(
        unbuilt_closure(std::iter::once(&root), &graph, &outputs),
        None
    );
}
