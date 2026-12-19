use super::{Caps, Grant, Ledger};
use crate::protocol::{EvalKind, LeaseRequest};

const CAPS: Caps = Caps {
    max_build_jobs: 8,
    max_eval_units: 6,
    max_total: 4,
    planner_eval_weight: 4,
};

fn build(slots: u32) -> LeaseRequest {
    LeaseRequest::Build { slots }
}

fn eval(eval: EvalKind) -> LeaseRequest {
    LeaseRequest::Eval { eval }
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-011"))]
fn builds_are_granted_free_slots_up_to_their_request() {
    let mut ledger = Ledger::new(CAPS);
    let first = ledger.offer(&build(5)).expect("fits");
    assert_eq!(first, Grant::Build { slots: 5 });
    ledger.take(first);
    // Under contention a build receives the slots that remain.
    let partial = ledger.offer(&build(5)).expect("partial grant");
    assert_eq!(partial, Grant::Build { slots: 3 });
    ledger.take(partial);
    assert_eq!(ledger.build_jobs(), 8);
    assert_eq!(ledger.offer(&build(1)), None);
    // A grant keeps its size until it is given back.
    ledger.give_back(first);
    assert_eq!(ledger.build_jobs(), 3);
    assert_eq!(ledger.offer(&build(9)), Some(Grant::Build { slots: 5 }));
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-012"))]
fn the_planner_eval_outweighs_small_evals() {
    assert_eq!(CAPS.eval_weight(EvalKind::Planner), 4);
    for small in [EvalKind::Catalog, EvalKind::Profiling, EvalKind::Cutoff] {
        assert_eq!(CAPS.eval_weight(small), 1);
    }
    let mut ledger = Ledger::new(CAPS);
    let planner = ledger.offer(&eval(EvalKind::Planner)).expect("fits");
    assert_eq!(planner, Grant::Eval { units: 4 });
    ledger.take(planner);
    assert_eq!(ledger.offer(&eval(EvalKind::Planner)), None);
    let small = ledger.offer(&eval(EvalKind::Cutoff)).expect("fits");
    assert_eq!(small, Grant::Eval { units: 1 });
}

#[test]
#[cfg_attr(any(), bloomery("CLI-DAEMON-ADMISSION-001"))]
fn every_cap_binds_in_its_own_units() {
    let mut ledger = Ledger::new(CAPS);
    for _ in 0..6 {
        let grant = ledger
            .offer(&eval(EvalKind::Catalog))
            .filter(|_| ledger.leases() < 4);
        if let Some(grant) = grant {
            ledger.take(grant);
        }
    }
    // The total lease cap binds before the eval units run out.
    assert_eq!((ledger.leases(), ledger.eval_units()), (4, 4));
    assert_eq!(ledger.offer(&eval(EvalKind::Catalog)), None);
    assert_eq!(ledger.offer(&build(1)), None);
    ledger.clear();
    assert_eq!(ledger.offer(&build(1)), Some(Grant::Build { slots: 1 }));
}
