//! Skills and the agent guide name `fleetlayer …` commands that agents run as written. This test checks every one
//! against the command line's own definition, so a renamed command or flag fails here, not in an agent's session.

use std::path::Path;

use clap::CommandFactory;

use crate::skill_check::{check as check_in, invocations, problems};

fn check(args: &[String]) -> Option<String> {
    check_in(&crate::Cli::command(), args)
}

#[test]
fn every_command_agents_are_told_to_run_exists() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (seen, problems) = problems(&root, "fleetlayer", &crate::Cli::command());
    assert!(seen > 10, "found only {seen} fleetlayer commands in the skills: is the search broken?");
    assert!(problems.is_empty(), "skills or docs name commands that don't exist:\n{}", problems.join("\n"));
}

#[test]
fn the_check_catches_what_it_should() {
    let w = |s: &str| invocations(s, "fleetlayer").remove(0);
    assert_eq!(check(&w("fleetlayer msg send --to a@b \"hi there --nope\"")), None);
    assert_eq!(check(&w("claude mcp add browser -- fleetlayer mcp browser@laptop --why x")), None);
    assert_eq!(check(&w("fleetlayer summaries deploy rollback --long")), None);
    assert_eq!(check(&w("fleetlayer --json status")), None);
    assert!(check(&w("fleetlayer --json stauts")).is_some());
    assert_eq!(check(&w("fleetlayer session start --tab r --cwd /x   # a comment --bogus")), None);
    assert!(check(&w("fleetlayer msg post --to a")).unwrap().contains("no subcommand post"));
    assert!(check(&w("fleetlayer session start --tabname r")).unwrap().contains("no flag --tabname"));
    assert!(check(&w("fleetlayer stauts")).unwrap().contains("no subcommand stauts"));
    // A command with both subcommands and its own words takes an unknown word as its own.
    assert_eq!(check(&w("fleetlayer ask \"Ship it today?\" --option a --option b")), None);
    assert_eq!(check(&w("fleetlayer ask --form - < q.json")), None);
    assert!(check(&w("fleetlayer ask --bogus")).unwrap().contains("no flag --bogus"));
    assert!(invocations("fleetlayer-node install", "fleetlayer").is_empty());
    // Choices are each checked; a signed format's header, a flag's value and a script's argument aren't commands.
    assert_eq!(invocations("fleetlayer session start|resume", "fleetlayer").len(), 2);
    assert!(
        check(&invocations("fleetlayer session start|rezume", "fleetlayer")[1])
            .unwrap()
            .contains("no subcommand rezume")
    );
    assert!(invocations("fleetlayer browser key revoke v1", "fleetlayer").is_empty());
    assert!(invocations("kubectl exec -n fleetlayer deploy/control -- fleetlayer-control", "fleetlayer").is_empty());
    assert!(invocations("scripts/release/sign-macos.sh <folder> fleetlayer fleetlayer-node", "fleetlayer").is_empty());
    assert_eq!(invocations("fleetlayer status; fleetlayer down", "fleetlayer").len(), 2);
    assert!(invocations("fleetlayer … --json", "fleetlayer").is_empty());
    // A command's own parameters after its target pass through; its flags before the target are still checked.
    assert_eq!(check(&w("fleetlayer run deploy@laptop --app web --why x")), None);
    assert!(check(&w("fleetlayer run --bogus deploy@laptop")).unwrap().contains("no flag --bogus"));
    // `fleetlayer admin` passes everything on; fleetlayer-control's own test checks those words.
    assert_eq!(check(&w("fleetlayer admin --db x.db node add server")), None);
    assert_eq!(check(&w("fleetlayer admin --help")), None);
}
