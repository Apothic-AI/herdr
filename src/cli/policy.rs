//! `herdr policy` — the operator's content policy, read and edited.
//!
//! This is a **local** command: it reads and writes
//! `<config root>/content-policy.json` directly, like `herdr config`, and never
//! talks to a running server. That is deliberate — the file is the policy, the
//! server reads it on every content read, so an edit takes effect without a
//! restart and cannot fail because no server is running.
//!
//! It exists so the file always has a validating writer. Hand-editing is
//! supported (the JSON is small and documented), but a typo in a hand-edited
//! policy fails *closed*: every content read is refused until it parses. `herdr
//! policy withhold|release` cannot produce that state, because it round-trips the
//! effective policy through the same parser the server uses and writes the result
//! atomically.

use std::io;

use crate::content_policy::{classify_id, ContentPolicy, PolicySource};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mutation {
    Withhold,
    Release,
}

pub(super) fn run_policy_command(args: &[String]) -> io::Result<i32> {
    let Some(subcommand) = args.first().map(String::as_str) else {
        return list(&[]);
    };
    match subcommand {
        "list" | "show" => list(&args[1..]),
        "withhold" => mutate(&args[1..], Mutation::Withhold),
        "release" => mutate(&args[1..], Mutation::Release),
        "path" => {
            if !args[1..].is_empty() {
                print_help();
                return Ok(2);
            }
            println!(
                "{}",
                ContentPolicy::path(&crate::config::config_dir()).display()
            );
            Ok(0)
        }
        "help" | "--help" | "-h" => {
            print_help();
            Ok(0)
        }
        _ => {
            print_help();
            Ok(2)
        }
    }
}

fn print_help() {
    eprintln!("herdr policy commands:");
    eprintln!("  herdr policy                       print the effective content policy");
    eprintln!("  herdr policy list [--json]         the same, machine-readable with --json");
    eprintln!(
        "  herdr policy withhold <ID>         refuse content reads for a workspace, tab or pane"
    );
    eprintln!("  herdr policy release <ID>          stop refusing them (this writes the file)");
    eprintln!("  herdr policy path                  print the policy file's path");
    eprintln!();
    eprintln!("IDs are herdr's own: w17 is a workspace, w17:t81 a tab, w17:p89 a pane.");
    eprintln!("The hold covers terminal text returned by the API (agent read, pane read,");
    eprintln!("selection read, copy search, edit scrollback). Your own TUI is not affected.");
}

fn list(args: &[String]) -> io::Result<i32> {
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "help" | "--help" | "-h" => {
                print_help();
                return Ok(0);
            }
            other => {
                eprintln!("unknown argument: {other}");
                eprintln!("usage: herdr policy list [--json]");
                return Ok(2);
            }
        }
    }

    let config_dir = crate::config::config_dir();
    let policy = match ContentPolicy::load(&config_dir) {
        Ok(policy) => policy,
        Err(err) => {
            eprintln!("{err}");
            return Ok(1);
        }
    };
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "withheld_workspaces": policy.withheld_workspaces.iter().collect::<Vec<_>>(),
                "withheld_tabs": policy.withheld_tabs.iter().collect::<Vec<_>>(),
                "withheld_panes": policy.withheld_panes.iter().collect::<Vec<_>>(),
                "source": policy.source.describe(),
                "load_error": serde_json::Value::Null,
            }))
            .expect("policy listing serializes")
        );
    } else {
        match &policy.source {
            PolicySource::Missing(path) => println!(
                "content policy: none configured (no file at {}); nothing is withheld",
                path.display()
            ),
            configured => println!("content policy: {}", configured.describe()),
        }
        println!(
            "  withheld workspaces: {}",
            joined(&policy.withheld_workspaces)
        );
        println!("  withheld tabs: {}", joined(&policy.withheld_tabs));
        println!("  withheld panes: {}", joined(&policy.withheld_panes));
    }
    Ok(0)
}

fn joined(ids: &std::collections::BTreeSet<String>) -> String {
    if ids.is_empty() {
        "(none)".to_string()
    } else {
        ids.iter().cloned().collect::<Vec<_>>().join(" ")
    }
}

fn mutate(args: &[String], mutation: Mutation) -> io::Result<i32> {
    let verb = match mutation {
        Mutation::Withhold => "withhold",
        Mutation::Release => "release",
    };
    let [id] = args else {
        eprintln!("usage: herdr policy {verb} <ID>");
        return Ok(2);
    };
    let Some(kind) = classify_id(id) else {
        eprintln!(
            "not a herdr id: {id:?} (expected w17 for a workspace, w17:t81 for a tab, \
             w17:p89 for a pane)"
        );
        return Ok(2);
    };

    let config_dir = crate::config::config_dir();
    // The effective policy, not the file: withholding on a machine that has no file
    // yet has to create one, and releasing an entry has to write a file that genuinely
    // omits it. A file that cannot be parsed is never overwritten — that would destroy a
    // policy whose meaning we could not read.
    let mut policy = match ContentPolicy::load(&config_dir) {
        Ok(policy) => policy,
        Err(err) => {
            eprintln!("{err}");
            return Ok(1);
        }
    };

    let changed = match mutation {
        Mutation::Withhold => {
            let already = match kind {
                "workspace" => policy.withheld_workspaces.contains(id.trim()),
                "tab" => policy.withheld_tabs.contains(id.trim()),
                _ => policy.withheld_panes.contains(id.trim()),
            };
            if !already {
                policy.set_withheld(kind, id.trim());
            }
            !already
        }
        Mutation::Release => policy.clear_withheld(kind, id.trim()),
    };

    if !changed {
        println!(
            "{kind} {id} is already {} by {}",
            match mutation {
                Mutation::Withhold => "withheld",
                Mutation::Release => "not withheld",
            },
            policy.source.describe()
        );
        return Ok(0);
    }

    let path = policy.save(&config_dir)?;
    println!(
        "{kind} {id} {} — wrote {}",
        match mutation {
            Mutation::Withhold => "withheld",
            Mutation::Release => "released",
        },
        path.display()
    );
    Ok(0)
}
