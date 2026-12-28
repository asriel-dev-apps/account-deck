mod deck;
mod picker;
mod service;

use anyhow::{Result, bail};
use deck::{Deck, start, state_text};
use picker::{Choice, Screen};
use service::{Account, exec, valid_name};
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
  type to filter, Up/Down to move, Enter or click to run, Esc to go back

The last row adds an account.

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
    let mut screen = Screen::open(deck.len())?;
    let job = loop {
        match screen.accounts(&mut deck, &rx)? {
            None => break None,
            Some(Choice::Account(service, account)) => {
                break Some(match service.enter_script(&account) {
                    Some(script) => Job::Run(script.into(), account, String::new()),
                    None => Job::Say(format!(
                        "{} uses a stored key. No login needed.",
                        account.name
                    )),
                });
            }
            Some(Choice::Add) => {
                if let Some(job) = add_account(&mut screen, &deck)? {
                    break Some(job);
                }
            }
        }
    };
    drop(screen);
    let _ = deck.save();
    match job {
        None => Ok(()),
        Some(Job::Say(text)) => {
            println!("{text}");
            Ok(())
        }
        Some(Job::Run(script, account, name)) => exec(&script, &account, &name),
        Some(Job::AddService(name, login, check)) => add(
            &name,
            &login,
            Some(check.as_str()).filter(|c| !c.is_empty()),
        ),
    }
}

enum Job {
    Say(String),
    Run(String, Account, String),
    AddService(String, String, String),
}

fn add_account(screen: &mut Screen, deck: &Deck) -> Result<Option<Job>> {
    let services: Vec<_> = deck.groups.iter().map(|g| &g.service).collect();
    let services: Vec<_> = services.into_iter().filter(|s| !s.add.is_empty()).collect();
    let mut names: Vec<&str> = services.iter().map(|s| s.name.as_str()).collect();
    names.push("Other service");
    let Some(chosen) = screen.choose("Add to which service?", &names)? else {
        return Ok(None);
    };
    let Some(service) = services.get(chosen) else {
        return add_service(screen);
    };
    let labels: Vec<&str> = service
        .add
        .iter()
        .map(|a| a.label.as_deref().unwrap_or(&a.run))
        .collect();
    let method = match labels.len() {
        1 => Some(0),
        _ => screen.choose("How do you sign in?", &labels)?,
    };
    let Some(action) = method.and_then(|i| service.add.get(i)) else {
        return Ok(None);
    };
    let name = match &action.ask {
        None => Some(String::new()),
        Some(title) => screen.ask(title, |n| new_name(deck, &service.name, n))?,
    };
    Ok(name.map(|name| Job::Run(action.run.clone(), Account::default(), name)))
}

fn add_service(screen: &mut Screen) -> Result<Option<Job>> {
    let filled = |t: &str| {
        if t.is_empty() {
            Err("required".to_string())
        } else {
            Ok(())
        }
    };
    let Some(name) = screen.ask("Service name", filled)? else {
        return Ok(None);
    };
    let Some(login) = screen.ask("Login command", filled)? else {
        return Ok(None);
    };
    let check = screen.ask("Status command (optional)", |_| Ok(()))?;
    Ok(check.map(|check| Job::AddService(name, login, check)))
}

fn new_name(deck: &Deck, service: &str, name: &str) -> Result<(), String> {
    valid_name(name)?;
    let mut groups = deck.groups.iter().filter(|g| g.service.name == service);
    if groups.any(|g| g.rows.iter().any(|r| r.account.name == name)) {
        return Err(format!("{name} already exists"));
    }
    Ok(())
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
                let method = group.service.method(a);
                println!(
                    "{}\t{name}\t{}\t{state}\t{method}",
                    group.service.name, a.detail
                );
            }
        }
    }
    let _ = deck.save();
    Ok(())
}
