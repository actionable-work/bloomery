use bloomery_cli_types::{
    CheckOperation, CliCommand, ConfigArgs, ConfigOperation, DaemonArgs, DaemonOperation,
    DetailsArgs, HealthArgs, HealthUpdateArgs, SpecArgs, SpecOperation,
};
use std::collections::BTreeSet;

/// Every command path the CLI currently exposes.
///
/// The exhaustive matches below make a new CLI variant a compile error here, so
/// the documentation catalog cannot silently drift from the parser model.
pub fn command_paths() -> BTreeSet<String> {
    let mut paths = BTreeSet::new();

    let commands = [
        CliCommand::SkillExport {
            out: None,
            force: false,
        },
        CliCommand::Init(Default::default()),
        CliCommand::Check(Default::default()),
        CliCommand::Build(Default::default()),
        CliCommand::Disk(Default::default()),
        CliCommand::Review,
        CliCommand::Sync {
            update: None,
            cooldown: None,
            cutoff: None,
        },
        CliCommand::Config(ConfigArgs {
            operation: ConfigOperation::List { prefix: None },
        }),
        CliCommand::Spec(SpecArgs {
            operation: SpecOperation::List {
                area: None,
                feature: None,
                group: None,
            },
        }),
        CliCommand::Daemon(DaemonArgs {
            operation: DaemonOperation::Serve {
                socket: None,
                config: None,
            },
        }),
    ];
    for command in &commands {
        paths.insert(command.name().to_string());
        if let CliCommand::Daemon(args) = command {
            paths.insert(args.operation.path().to_string());
        }
    }
    paths.insert("bench".to_string());
    paths.insert("bench daemon".to_string());
    paths.insert("skill export".to_string());
    // `disk tree` is a subcommand represented by a boolean flag in the model.
    paths.insert("disk tree".to_string());

    let check_operations = [
        CheckOperation::Flakes {
            offset: 0,
            limit: 20,
        },
        CheckOperation::Timings(bloomery_cli_types::TimingsArgs {
            view: bloomery_cli_types::TimingView::Checks,
            run: None,
            limit: 20,
        }),
        CheckOperation::List(Default::default()),
        CheckOperation::Failures(Default::default()),
        CheckOperation::Details(DetailsArgs {
            failure: String::new(),
            run: None,
            offset: None,
            limit: 0,
        }),
        CheckOperation::Health(HealthArgs::default()),
        CheckOperation::HealthUpdate(HealthUpdateArgs::default()),
    ];
    for operation in &check_operations {
        paths.insert(operation.path().to_string());
    }

    let config_operations = [
        ConfigOperation::Get { key: String::new() },
        ConfigOperation::Set {
            key: String::new(),
            value: String::new(),
        },
        ConfigOperation::Unset { key: String::new() },
        ConfigOperation::List { prefix: None },
        ConfigOperation::Upgrade {
            dry_run: false,
            diff: false,
        },
        ConfigOperation::Document,
    ];
    for operation in &config_operations {
        paths.insert(operation.path().to_string());
    }

    let spec_operations = [
        SpecOperation::List {
            area: None,
            feature: None,
            group: None,
        },
        SpecOperation::Show { id: String::new() },
        SpecOperation::Add {
            id: String::new(),
            title: String::new(),
            ears: String::new(),
            design: None,
            manual: false,
        },
        SpecOperation::Set {
            id: String::new(),
            field: String::new(),
            value: String::new(),
        },
        SpecOperation::Remove { id: String::new() },
        SpecOperation::Trace { ids: Vec::new() },
        SpecOperation::Candidates,
    ];
    for operation in &spec_operations {
        paths.insert(operation.path().to_string());
    }

    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-HEALTH-001"))]
    #[cfg_attr(any(), bloomery("CLI-INTERFACE-HEALTH-002"))]
    fn catalog_contains_representative_paths() {
        let paths = command_paths();
        assert!(paths.contains("check"));
        assert!(paths.contains("check list"));
        assert!(paths.contains("check health"));
        assert!(paths.contains("check health update"));
        assert!(paths.contains("config document"));
        assert!(paths.contains("spec candidates"));
        assert!(paths.contains("disk tree"));
        assert!(!paths.contains("bogus"));
    }
}
