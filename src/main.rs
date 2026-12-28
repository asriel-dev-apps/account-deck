mod deck;
mod picker;
mod service;

use anyhow::{Context, Result, bail};
use deck::{Deck, start, state_text};
use std::io::IsTerminal;
use std::process::ExitCode;
use std::sync::mpsc::channel;

const HELP: &str = "\
Pick an account and log in.

Usage:
  acct [FILTER]                    Pick an account
  acct -l                          Print accounts and exit
  acct add NAME LOGIN [CHECK]      Add a service
  acct -h                          Show help

Keys:
  type to filter, Up/Down to move, Enter or click to run, Esc to cancel

Example:
  acct add Netlify 'netlify login' 'netlify api getCurrentUser >/dev/null'
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("acct: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["-h" | "--help"] => {
            print!("{HELP}");
            Ok(())
        }
        ["-l" | "--list"] => print_accounts(),
        ["add", name, login] => add(name, login, None),
        ["add", name, login, check] => add(name, login, Some(check)),
        ["add", ..] => bail!("usage: acct add NAME LOGIN [CHECK]"),
        [flag, ..] if flag.starts_with('-') => bail!("unknown option {flag}. See acct -h"),
        words => pick(words.join(" ")),
    }
}

fn add(name: &str, login: &str, check: Option<&str>) -> Result<()> {
    let path = service::add(name, login, check)?;
    println!("Added {name} to {}", path.display());
    Ok(())
}

fn pick(filter: String) -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("not a terminal. Use acct -l to print accounts");
    }
    let services = service::installed()?;
    let (tx, rx) = channel();
    start(&services, &tx);
    let mut deck = Deck::new(services, filter);
    let picked = picker::pick(&mut deck, &rx)?;
    let _ = deck.save();
    match picked {
        Some((_, account)) if service::Service::uses_key(&account) => {
            println!("{} uses an access key. No login needed.", account.name);
            Ok(())
        }
        Some((service, account)) => Err(service.run(&account)).context("cannot run the command"),
        None => Ok(()),
    }
}

fn print_accounts() -> Result<()> {
    let services = service::installed()?;
    let (tx, rx) = channel();
    start(&services, &tx);
    drop(tx);
    let mut deck = Deck::new(services, String::new());
    let mut printed = vec![false; deck.groups.len()];
    for msg in rx {
        deck.apply(msg);
        for (group, done) in deck.groups.iter().zip(&mut printed) {
            if *done || group.pending() {
                continue;
            }
            *done = true;
            for row in &group.rows {
                let a = &row.account;
                let name = if a.name.is_empty() { "-" } else { &a.name };
                let state = state_text(a.state);
                println!("{}\t{name}\t{}\t{state}", group.service.name, a.detail);
            }
        }
    }
    let _ = deck.save();
    Ok(())
}
