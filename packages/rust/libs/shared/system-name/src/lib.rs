//! Pure operations on explicit Nix system names.

/// Requested systems with repeats removed, keeping first-occurrence order.
pub fn deduplicate_systems(systems: &[String]) -> Vec<String> {
    let mut deduplicated = Vec::new();
    for system in systems {
        if !deduplicated.contains(system) {
            deduplicated.push(system.clone());
        }
    }
    deduplicated
}

/// Whether `value` is a safe Nix system name for attribute paths and arguments.
pub fn valid_system_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-FLAGS-037"))]
    fn repeated_systems_keep_first_occurrence_order() {
        let systems = ["x86_64-linux", "aarch64-darwin", "x86_64-linux"].map(String::from);
        assert_eq!(
            deduplicate_systems(&systems),
            ["x86_64-linux", "aarch64-darwin"]
        );
        assert!(deduplicate_systems(&[]).is_empty());
    }

    #[test]
    fn system_names_reject_path_syntax() {
        assert!(valid_system_name("x86_64-linux"));
        assert!(!valid_system_name("../x86_64-linux"));
        assert!(!valid_system_name(""));
    }
}
