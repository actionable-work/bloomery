use super::*;

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-024"))]
fn sustained_backlog_can_share_busy_threads() {
    let busy = Sample {
        load: Some((31, 100.)),
        mib: 8192,
    };
    for age in [1999, 2000] {
        for active in 4..=8 {
            for pending in [active - 1, active] {
                let backlog = backlogged(Duration::from_millis(age), pending, active);
                let expected = age == 2000 && pending == active && active < 8;
                assert_eq!(admit(active, 16, Some(busy), 1, backlog), expected);
                assert!(!admit(active, 16, Some(busy), 6, backlog));
                assert!(!admit(
                    active,
                    16,
                    Some(Sample {
                        load: Some((32, 100.)),
                        ..busy
                    }),
                    1,
                    backlog
                ));
            }
        }
    }
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-022"))]
fn largest_first_keeps_original_slots() {
    let order = Mutex::new(vec![]);
    let result = drain(
        &[1, 3, 2],
        1,
        |&i| i,
        |&i| {
            order.lock().unwrap().push(i);
            i
        },
        |_, _| Some(()),
        Duration::ZERO,
    );
    assert_eq!(order.into_inner().unwrap(), [3, 2, 1]);
    assert_eq!(result, [1, 3, 2]);
}

#[test]
#[cfg(target_os = "linux")]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-023"))]
fn shared_reservations_are_released() {
    use std::fs;
    let pool = env::temp_dir().join(format!("slots-{}", std::process::id()));
    fs::create_dir(&pool).unwrap();
    for slot in ["a", "b"] {
        fs::create_dir(pool.join(slot)).unwrap();
    }
    let (first, one) = reserve(&pool).unwrap();
    let (second, two) = reserve(&pool).unwrap();
    assert_eq!((one, two), (1, 2));
    assert!(reserve(&pool).is_none());
    drop(first);
    assert_eq!(reserve(&pool).unwrap().1, 2);
    drop(second);
    assert_eq!(reserve(&pool).unwrap().1, 1);
    // A second pool must see the worker's reservation throughout its batch.
    drain(
        &[(); 7],
        1,
        |_| 0,
        |_| assert_eq!(reserve(&pool).unwrap().1, 2),
        |_, _| reserve(&pool),
        Duration::ZERO,
    );
    assert_eq!(reserve(&pool).unwrap().1, 1);
    fs::remove_dir(pool.join("b")).unwrap();
    let free = Sample {
        load: Some((0, 0.)),
        mib: 8192,
    };
    let ids = drain(
        &[(); 7],
        8,
        |_| 0,
        |_| thread::current().id(),
        |active, _| acquire(active, 8, false, || Some(free), || reserve(&pool)),
        Duration::ZERO,
    );
    assert_eq!(ids, [ids[0]; 7]);
    fs::remove_dir_all(pool).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-022"))]
fn compile_realistic_batches_once_in_input_order() {
    for count in [7, 38, 128] {
        let units: Vec<_> = (0..count).collect();
        let seen = Mutex::new(Vec::new());
        let result = drain(
            &units,
            8,
            |&id| id,
            |&id| {
                seen.lock().unwrap().push(id);
                (id, thread::current().id())
            },
            |_, _| Some(()),
            Duration::ZERO,
        );
        let mut calls = seen.into_inner().unwrap();
        calls.sort();
        assert_eq!(calls, units);
        assert_eq!(result.iter().map(|p| p.0).collect::<Vec<_>>(), units);
        assert_eq!(
            result
                .iter()
                .map(|p| p.1)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            count.min(8) as usize
        );
    }
}

#[test]
#[should_panic(expected = "compiler failed")]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-025"))]
fn panic_stops_a_pool_denied_growth() {
    drain(
        &[(); 7],
        8,
        |_| 0,
        |_| panic!("compiler failed"),
        |active, _| acquire(active, 8, false, || None, || None::<((), usize)>),
        Duration::ZERO,
    );
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-023"))]
fn reservations_match_available_budget() {
    for active in 1..8 {
        for held in active..12 {
            for budget in 0..=12 {
                for spare in [0, 1535] {
                    let read = || {
                        Some(Sample {
                            load: Some((0, 0.)),
                            mib: 512 + budget * 1536 + spare,
                        })
                    };
                    let token = acquire(active, 8, false, read, || Some(((), held + 1)));
                    assert_eq!(token, (held < budget).then_some(Some(())));
                }
            }
        }
    }
    let memory = std::cell::Cell::new(8192);
    assert!(
        acquire(
            1,
            8,
            false,
            || Some(Sample {
                load: None,
                mib: memory.get()
            }),
            || {
                memory.set(0);
                Some(((), 2))
            }
        )
        .is_none()
    );
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-024"))]
fn denied_growth_skips_locks_and_backs_off() {
    let busy = Sample {
        load: Some((64, 100.)),
        mib: 8192,
    };
    for reading in [
        None,
        Some(busy),
        Some(Sample { load: None, ..busy }),
        Some(Sample {
            load: Some((0, 0.)),
            mib: 5119,
        }),
    ] {
        assert!(acquire::<()>(2, 8, false, || reading, || panic!("opened slots")).is_none());
    }
    assert!(RETRY >= Duration::from_millis(50));
    for reading in [busy, Sample { load: None, ..busy }] {
        assert_eq!(
            acquire(1, 8, false, || Some(reading), || Some(((), 2))),
            Some(Some(()))
        );
    }
}

#[test]
#[cfg_attr(any(), bloomery("NIXLIB-GRAPH-UNUSED-025"))]
fn single_worker_drains_every_queue() {
    for cap in [1, 8] {
        for count in 0..=5 {
            let ids: Vec<_> = (0..count).collect();
            for mask in 0..1usize << count {
                let large = |i: &usize| (mask >> i) & 1 == 1;
                let expected: Vec<_> = ids
                    .iter()
                    .filter(|i| large(i))
                    .chain(ids.iter().filter(|i| !large(i)))
                    .copied()
                    .collect();
                let calls = Mutex::new(Vec::new());
                let result = drain(
                    &ids,
                    cap,
                    |i| u64::from(large(i)),
                    |&i| {
                        calls.lock().unwrap().push(i);
                        i
                    },
                    |active, _| acquire(active, cap, false, || None, || None::<((), usize)>),
                    Duration::ZERO,
                );
                assert_eq!(calls.into_inner().unwrap(), expected);
                assert_eq!(result, ids);
            }
        }
    }
}
