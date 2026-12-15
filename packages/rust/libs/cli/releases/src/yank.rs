//! Repair original yanks even when Cargo's broad update already picked a fix.
use super::*;

pub(super) struct Repair<'a> {
    pub pin: &'a Pin,
    pub old: &'a Release,
    pub graph: &'a [Pin],
    pub before: &'a [Pin],
    pub policy: &'a Policy,
}

pub(super) enum Outcome {
    Changed,
    DependentChanged,
    Stable(Option<Release>),
    Blocked(String),
}

fn depends_on(parent: &Pin, child: &Pin) -> bool {
    parent.dependencies.iter().any(|dep| {
        let mut parts = dep.split_whitespace();
        parts.next() == Some(&child.name)
            && parts.next().is_none_or(|v| v == child.version)
            && parts
                .next()
                .is_none_or(|s| Some(s.trim_matches(['(', ')'])) == child.source.as_deref())
    })
}

// Walk reverse Cargo.lock edges breadth first, keeping one path per ancestor.
fn ancestors<'a>(graph: &'a [Pin], pin: &'a Pin) -> Vec<(&'a Pin, String)> {
    let mut paths = vec![(pin, format!("{} ={}", pin.name, pin.version))];
    let mut i = 0;
    while i < paths.len() {
        let (child, path) = paths[i].clone();
        for parent in graph.iter().filter(|p| depends_on(p, child)) {
            if !paths.iter().any(|(p, _)| std::ptr::eq(*p, parent)) {
                paths.push((parent, format!("{} -> {path}", parent.name)));
            }
        }
        i += 1;
    }
    paths
}

pub(super) fn blocked_dependency(
    graph: &[Pin],
    child: &Pin,
    repairs: &[(&Pin, Release)],
    error: &str,
) -> Option<String> {
    for (ancestor, path) in ancestors(graph, child) {
        if let Some((fix, old)) = repairs
            .iter()
            .find(|(pin, old)| std::ptr::eq(*pin, ancestor) && pin.version != old.version)
        {
            return Some(format!(
                "cannot repair yanked {}@{} with {}@{}: dependency chain {path} is blocked by cooldown. {error} Review [checks.yanked.exceptions] for {}@{}.",
                fix.name, old.version, fix.name, fix.version, fix.name, old.version
            ));
        }
    }
    None
}

impl Repair<'_> {
    fn recent(&self, r: &Release) -> Result<bool, String> {
        Ok(self.policy.applies(&self.pin.name) && Some(r.instant()?) > self.policy.cutoff)
    }

    fn choices<'a>(&self, all: &'a [Release]) -> Result<Vec<&'a Release>, String> {
        let mut eligible = Vec::new();
        let mut recent = Vec::new();
        let published = self.old.instant()?;
        for r in all {
            if r.yanked
                || line(&r.version) != line(&self.old.version)
                || (prerelease(&r.version) && !prerelease(&self.old.version))
            {
                continue;
            }
            if !self.recent(r)? {
                eligible.push(r)
            } else if self.old.yanked
                && r.instant()? > published
                && self
                    .before
                    .iter()
                    .any(|p| p.name == self.pin.name && p.version == self.old.version)
            {
                recent.push((r.instant()?, r))
            }
        }
        recent.sort_by_key(|(date, _)| *date);
        eligible.extend(recent.into_iter().map(|(_, r)| r));
        Ok(eligible)
    }

    pub fn resolve(
        &self,
        registry: &mut Registry<impl Lookup>,
        update: &mut impl FnMut(&str, &str) -> Result<(), String>,
        root: &Path,
        bytes: &[u8],
        seen: &BTreeSet<Vec<u8>>,
    ) -> Result<Outcome, String> {
        let pin = self.pin;
        let mut detail = String::new();
        let spec = format!("{}@{}", pin.name, pin.version);
        for candidate in self.choices(registry.get(&pin.name)?)? {
            if candidate.version == pin.version {
                return Ok(Outcome::Stable(
                    self.recent(candidate)?.then(|| candidate.clone()),
                ));
            }
            match update(&spec, &candidate.version) {
                Ok(()) => return Ok(Outcome::Changed),
                Err(error) => detail = error,
            }
        }
        let paths = ancestors(self.graph, pin);
        for (parent, _) in paths.iter().skip(1).filter(|(p, _)| p.crates_io()) {
            let all = registry.get(&parent.name)?;
            let locked = current_release(all, parent, self.before)
                .or_else(|| all.iter().find(|r| r.version == parent.version))
                .ok_or_else(|| format!("missing registry record for {}", parent.name))?;
            let parent_repair = Repair {
                pin: parent,
                old: locked,
                ..*self
            };
            let spec = format!("{}@{}", parent.name, parent.version);
            for r in parent_repair.choices(all)? {
                if r.version == parent.version
                    || (!locked.yanked
                        && Version::locked(&r.version)? <= Version::locked(&locked.version)?)
                {
                    continue;
                }
                if update(&spec, &r.version).is_ok() {
                    let path = root.join("Cargo.lock");
                    if !seen.contains(&fs::read(&path).map_err(|e| e.to_string())?) {
                        return Ok(Outcome::DependentChanged);
                    }
                    fs::write(path, bytes).map_err(|e| e.to_string())?;
                }
            }
        }
        let chain = paths
            .iter()
            .filter(|(p, _)| !self.graph.iter().any(|parent| depends_on(parent, p)))
            .map(|(_, path)| path.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let chain = if chain.is_empty() {
            &paths[0].1
        } else {
            &chain
        };
        Ok(Outcome::Blocked(format!(
            "cannot move yanked {}@{} pinned by {chain}. {detail} Review manifest constraints or consider a reviewed [checks.yanked.exceptions] entry for {}@{}.",
            pin.name, self.old.version, pin.name, self.old.version
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CUTOFF: &str = "2026-01-10T00:00:00Z";

    struct Index;
    impl Lookup for Index {
        fn releases(&self, name: &str) -> Result<Vec<Release>, String> {
            let versions = match name {
                "wide" => ["2.0.0", "1.0.2", "1.0.1", "0.9.0"],
                "recent-parent" => ["1.2.0", "1.1.0", "1.0.1", "1.0.0"],
                "ecdsa" => ["0.17.2", "0.17.1", "0.17.0", "0.16.9"],
                "p521" => ["0.14.2", "0.14.1", "0.14.0", "0.13.3"],
                "parent" => ["1.1.0", "1.0.0", "0.9.0", "0.8.0"],
                _ => ["1.2.0", "1.1.0", "1.0.1", "1.0.0"],
            };
            Ok(versions
                .into_iter()
                .enumerate()
                .map(|(i, v)| Release {
                    version: v.into(),
                    yanked: !matches!(name, "parent" | "recent-parent" | "dep") && i == 2,
                    published: format!(
                        "2026-01-{:02}T00:00:00Z",
                        if name == "wide" {
                            [11, 12, 5, 1][i]
                        } else if name == "recent-parent" {
                            [14, 12, 11, 1][i]
                        } else if name == "parent" {
                            1
                        } else {
                            [14, 12, 5, 1][i]
                        }
                    ),
                })
                .collect())
        }
    }

    fn pin(name: &str, version: &str) -> String {
        format!(
            "[[package]]\nname='{name}'\nversion='{version}'\nsource='registry+https://index.crates.io'\n"
        )
    }

    fn resolve(
        test: &str,
        original: &str,
        initial: &str,
        mut cargo: impl FnMut(&str, &str, &str) -> Result<String, String>,
    ) -> Result<(String, Vec<Hold>), String> {
        let dir = std::env::temp_dir().join(format!("bloomery-yank-{test}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Cargo.lock");
        fs::write(&path, initial).unwrap();
        let policy = Policy::from_config(
            None,
            &Overrides {
                cooldown: None,
                cutoff: Some(CUTOFF),
            },
        )
        .unwrap();
        let result = enforce(
            &dir,
            Some(original.as_bytes()),
            &policy,
            &mut Registry::new(Index),
            |spec, v| {
                let next = cargo(&fs::read_to_string(&path).unwrap(), spec, v)?;
                fs::write(&path, next).unwrap();
                Ok(())
            },
        );
        let lock = fs::read_to_string(path).unwrap();
        fs::remove_dir_all(dir).unwrap();
        result.map(|holds| (lock, holds))
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-014"))]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-016"))]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-017"))]
    fn oldest_fixes_replace_both_retained_and_broadly_updated_yanks() {
        let original = pin("ecdsa", "0.17.0") + &pin("p521", "0.14.0");
        let initial = original.replace("0.14.0", "0.14.2");
        let (lock, holds) = resolve("fix", &original, &initial, |lock, spec, v| {
            let (_, old) = spec.split_once('@').unwrap();
            Ok(lock.replace(old, v))
        })
        .unwrap();
        assert_eq!(lock, pin("ecdsa", "0.17.1") + &pin("p521", "0.14.1"));
        assert_eq!(holds.len(), 2);
        assert_eq!(
            holds[0].to_string(),
            "cooldown bypassed for yanked ecdsa 0.17.0 -> 0.17.1 (published 2026-01-12T00:00:00Z)"
        );
        assert_eq!(
            serde_json::to_value(&holds[1]).unwrap()["bypass"]["version"],
            "0.14.1"
        );
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-015"))]
    fn eligible_downgrade_precedes_recent_fix() {
        let original = pin("child", "1.0.1");
        let (lock, holds) = resolve("eligible", &original, &pin("child", "1.2.0"), |_, _, v| {
            Ok(pin("child", v))
        })
        .unwrap();
        assert_eq!(lock, pin("child", "1.0.0"));
        assert!(holds.is_empty());
    }

    fn constrained() -> String {
        "[[package]]\nname='app'\nversion='1.0.0'\ndependencies=['parent']\n".to_owned()
            + &pin("parent", "1.0.0")
            + "dependencies=['ecdsa 0.17.0']\n"
            + &pin("ecdsa", "0.17.0")
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-018"))]
    fn relaxes_parent_before_retrying_child() {
        let original = constrained();
        let (lock, holds) = resolve("parent", &original, &original, |lock, spec, v| {
            match (spec, v) {
                ("parent@1.0.0", "1.1.0") => Ok(lock.replace("1.0.0", "1.1.0")),
                ("ecdsa@0.17.0", "0.17.1") if lock.contains("1.1.0") => {
                    Ok(lock.replace("0.17.0", v))
                }
                _ => Err("pinned".into()),
            }
        })
        .unwrap();
        assert!(lock.contains("0.17.1"));
        assert_eq!(holds.len(), 1);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-019"))]
    fn names_the_pinning_chain() {
        let original = constrained();
        let error =
            resolve("fail", &original, &original, |_, _, _| Err("pinned".into())).unwrap_err();
        assert!(error.contains("app -> parent -> ecdsa =0.17.0"));
        assert!(error.contains("reviewed [checks.yanked.exceptions]"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-015"))]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-016"))]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-006"))]
    fn broad_ranges_never_offer_another_line_even_for_a_single_copy() {
        for other in ["".to_string(), pin("wide", "2.0.0")] {
            let original = pin("wide", "1.0.1") + &other;
            let initial = if other.is_empty() {
                pin("wide", "2.0.0")
            } else {
                original.clone()
            };
            let (lock, holds) = resolve("wide", &original, &initial, |lock, spec, v| {
                let (_, old) = spec.split_once('@').unwrap();
                Ok(lock.replace(old, v))
            })
            .unwrap();
            assert_eq!(lock, pin("wide", "1.0.2") + &other);
            assert_eq!(holds.len(), 1 + usize::from(!other.is_empty()));
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-016"))]
    fn unrelated_recent_pin_stays_under_cooldown() {
        let old = pin("ecdsa", "0.17.0") + &pin("dep", "1.0.0");
        let initial = old.replace("1.0.0", "1.2.0");
        let (lock, holds) = resolve("unrelated", &old, &initial, |lock, spec, v| {
            Ok(lock.replace(spec.split_once('@').unwrap().1, v))
        })
        .unwrap();
        assert_eq!(lock, pin("ecdsa", "0.17.1") + &pin("dep", "1.0.1"));
        assert_eq!(holds.iter().filter(|h| h.bypass.is_some()).count(), 1);
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-018"))]
    fn recent_dependent_cannot_unlock_a_yank() {
        let old = constrained().replace("parent", "recent-parent");
        let error = resolve("recent", &old, &old, |_, spec, _| {
            assert_eq!(spec, "ecdsa@0.17.0");
            Err("pinned".into())
        })
        .unwrap_err();
        assert!(error.contains("recent-parent -> ecdsa"));
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-019"))]
    fn blocked_transitive_names_yank_fix_and_chain() {
        let old = pin("ecdsa", "0.17.0");
        let error = resolve("transitive", &old, &old, |_, spec, v| {
            if spec.starts_with("ecdsa@") {
                Ok(pin("ecdsa", v) + "dependencies=['dep']\n" + &pin("dep", "1.2.0"))
            } else {
                Err("requires dep >=1.1".into())
            }
        })
        .unwrap_err();
        for part in [
            "yanked ecdsa@0.17.0",
            "ecdsa@0.17.1",
            "ecdsa -> dep =1.2.0",
            "requires dep >=1.1",
        ] {
            assert!(error.contains(part), "{error}");
        }
    }

    #[test]
    #[cfg_attr(any(), bloomery("CLI-SYNC-COOLDOWN-009"))]
    fn missing_original_record_fails_closed_after_broad_update() {
        let error = resolve(
            "missing",
            &pin("wide", "1.0.3"),
            &pin("wide", "1.0.2"),
            |_, _, _| unreachable!(),
        )
        .unwrap_err();
        assert!(error.contains("missing crates.io data for wide@1.0.3"));
    }
}
