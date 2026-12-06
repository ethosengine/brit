//! Compiled parser exposure. This is not behavioral conformance or acceptance evidence.
use clap::{Arg, Command};
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Surface {
    schema_version: u8,
    evidence_kind: &'static str,
    source_head: &'static str,
    source_state: &'static str,
    frontend_presets: &'static str,
    command: CommandSurface,
    /// Declared dispatch contracts, independently of parser spellings or parity evidence.
    command_contracts: Vec<CommandContract>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CommandContract {
    command: String,
    native: &'static str,
    purpose: String,
    git_compat: &'static str,
    git_compat_evidence: Option<&'static str>,
}

pub(crate) fn has_git_contract(command: &str) -> bool {
    command == "init"
}

fn contracts(command: &Command) -> Vec<CommandContract> {
    let mut rows: Vec<_> = command
        .get_subcommands()
        .filter(|sub| sub.get_name() != "help")
        .map(|sub| {
            let name = sub.get_name();
            let native = match name {
                "init" | "peer" | "context" | "integrate" | "snapshot" | "build" | "feedback" => "elohim",
                _ => "existing-brit-command",
            };
            CommandContract {
                command: name.to_owned(),
                native,
                purpose: sub
                    .get_about()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("Inspect {name} help for its supported operations")),
                git_compat_evidence: has_git_contract(name).then_some("brit-cli/tests/init.rs"),
                git_compat: if has_git_contract(name) {
                    "supported-forms"
                } else {
                    "undeclared"
                },
            }
        })
        .collect();
    rows.extend(crate::bridge::BRIDGED.iter().map(|name| CommandContract {
        command: (*name).to_owned(),
        native: "external-git-guidance",
        purpose: format!("Direct the caller to stock Git for {name}"),
        git_compat_evidence: None,
        git_compat: "undeclared",
    }));
    rows.sort_by(|a, b| a.command.cmp(&b.command));
    rows
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CommandSurface {
    name: String,
    aliases: Vec<String>,
    /// The subcommand's flag spellings (`branch -d`, `branch --delete`), which clap parses
    /// as the subcommand itself.
    short_flag: Option<char>,
    short_flag_aliases: Vec<char>,
    long_flag: Option<String>,
    long_flag_aliases: Vec<String>,
    hidden: bool,
    options: Vec<ArgumentSurface>,
    positionals: Vec<ArgumentSurface>,
    subcommands: Vec<CommandSurface>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ArgumentSurface {
    id: String,
    long: Option<String>,
    long_aliases: Vec<String>,
    short: Option<char>,
    short_aliases: Vec<char>,
    value_names: Vec<String>,
    required: bool,
    global: bool,
    possible_values: Vec<String>,
}

pub(crate) fn introspect(mut command: Command) -> Surface {
    // Build expands inferred argument names, global arguments and generated help
    // in exactly the assembled parser, including feature-gated commands.
    command.build();
    Surface {
        schema_version: 1,
        evidence_kind: "parser-surface",
        source_head: env!("BRIT_GIT_SHA"),
        source_state: env!("BRIT_SOURCE_STATE"),
        frontend_presets: env!("BRIT_FEATURES"),
        command: command_surface(&command),
        command_contracts: contracts(&command),
    }
}

fn command_surface(command: &Command) -> CommandSurface {
    CommandSurface {
        name: command.get_name().to_owned(),
        aliases: command.get_all_aliases().map(str::to_owned).collect(),
        short_flag: command.get_short_flag(),
        short_flag_aliases: command.get_all_short_flag_aliases().collect(),
        long_flag: command.get_long_flag().map(str::to_owned),
        long_flag_aliases: command.get_all_long_flag_aliases().map(str::to_owned).collect(),
        hidden: command.is_hide_set(),
        options: command
            .get_arguments()
            .filter(|arg| !arg.is_positional())
            .map(argument_surface)
            .collect(),
        positionals: command.get_positionals().map(argument_surface).collect(),
        subcommands: command.get_subcommands().map(command_surface).collect(),
    }
}

fn argument_surface(arg: &Arg) -> ArgumentSurface {
    ArgumentSurface {
        id: arg.get_id().as_str().to_owned(),
        long: arg.get_long().map(str::to_owned),
        long_aliases: arg
            .get_all_aliases()
            .unwrap_or_default()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        short: arg.get_short(),
        short_aliases: arg.get_all_short_aliases().unwrap_or_default(),
        value_names: arg
            .get_value_names()
            .unwrap_or_default()
            .iter()
            .map(ToString::to_string)
            .collect(),
        required: arg.is_required_set(),
        global: arg.is_global_set(),
        possible_values: arg
            .get_possible_values()
            .iter()
            .map(|value| value.get_name().to_owned())
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn declared_contracts_identify_their_operation_and_compatibility_evidence() {
        let rows = contracts(&crate::public_command());
        assert!(rows.iter().all(|row| !row.purpose.is_empty()));
        for row in rows {
            assert_eq!(row.git_compat_evidence.is_some(), has_git_contract(&row.command));
            if let Some(path) = row.git_compat_evidence {
                let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
                let path = path.strip_prefix("brit-cli/").expect("CLI-owned evidence");
                assert!(root.join(path).is_file(), "missing {} evidence at {path}", row.command);
            }
        }
    }

    #[test]
    fn parser_aliases_values_positionals_and_inherited_options_are_exposed() {
        let command = Command::new("fixture")
            .arg(
                Arg::new("mode")
                    .long("mode")
                    .alias("hidden-mode")
                    .visible_alias("public-mode")
                    .short('m')
                    .short_alias('M')
                    .value_name("MODE")
                    .value_parser(["fast", "safe"])
                    .global(true),
            )
            .subcommand(
                Command::new("operation")
                    .alias("hidden-op")
                    .visible_alias("op")
                    .short_flag('o')
                    .long_flag("operate")
                    .arg(Arg::new("target").required(true)),
            )
            .subcommand(Command::new("secret").short_flag('S').hide(true));
        let value = serde_json::to_value(introspect(command)).unwrap();
        assert_eq!(value["evidenceKind"], "parser-surface");
        let child = &value["command"]["subcommands"][0];
        assert_eq!(child["aliases"], serde_json::json!(["hidden-op", "op"]));
        assert_eq!(child["positionals"][0]["required"], true);
        assert_eq!(child["shortFlag"], "o");
        assert_eq!(child["longFlag"], "operate");
        assert_eq!(child["hidden"], false);
        let secret = &value["command"]["subcommands"][1];
        assert_eq!(secret["shortFlag"], "S");
        assert_eq!(secret["longFlag"], serde_json::Value::Null);
        assert_eq!(secret["hidden"], true);
        let inherited = child["options"]
            .as_array()
            .unwrap()
            .iter()
            .find(|arg| arg["id"] == "mode")
            .unwrap();
        assert_eq!(inherited["global"], true);
        assert_eq!(
            inherited["longAliases"],
            serde_json::json!(["hidden-mode", "public-mode"])
        );
        assert_eq!(inherited["shortAliases"], serde_json::json!(["M"]));
        assert_eq!(inherited["valueNames"], serde_json::json!(["MODE"]));
        assert_eq!(inherited["possibleValues"], serde_json::json!(["fast", "safe"]));
    }
}
