use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const BUILTIN: &str = include_str!("services.toml");
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub name: String,
    pub cli: String,
    pub list: Option<String>,
    pub check: Option<String>,
    pub login: String,
    pub switch: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub methods: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<Action>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub label: Option<String>,
    pub ask: Option<String>,
    pub run: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    service: Vec<Service>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum State {
    #[default]
    Unknown,
    LoginRequired,
    LoggedIn,
    Active,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Account {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub detail: String,
    pub kind: String,
    pub state: State,
}

fn dir(var: &str, fallback: &str) -> Result<PathBuf> {
    let base = match std::env::var_os(var).filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(fallback),
    };
    Ok(base.join("acct"))
}

pub fn config_path() -> Result<PathBuf> {
    Ok(dir("XDG_CONFIG_HOME", ".config")?.join("services.toml"))
}

pub fn cache_path() -> Result<PathBuf> {
    Ok(dir("XDG_CACHE_HOME", ".cache")?.join("accounts.json"))
}

fn user_file() -> Result<File> {
    let path = config_path()?;
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).with_context(|| format!("invalid {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(File::default()),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn merge(builtin: Vec<Service>, user: Vec<Service>) -> Vec<Service> {
    let mut all = builtin;
    for s in user {
        match all
            .iter_mut()
            .find(|b| b.name.eq_ignore_ascii_case(&s.name))
        {
            Some(b) => *b = s,
            None => all.push(s),
        }
    }
    all
}

fn all() -> Result<Vec<Service>> {
    let builtin: File = toml::from_str(BUILTIN).context("invalid built-in services")?;
    Ok(merge(builtin.service, user_file()?.service))
}

pub fn installed() -> Result<Vec<Service>> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<_> = std::env::split_paths(&path).collect();
    let exists = |cli: &str| dirs.iter().any(|d| d.join(cli).is_file()) || Path::new(cli).is_file();
    let usable = |s: &Service| !s.disabled && exists(&s.cli);
    Ok(all()?.into_iter().filter(usable).collect())
}

pub fn add(name: &str, login: &str, check: Option<&str>) -> Result<PathBuf> {
    let cli = login.split_whitespace().next().unwrap_or_default();
    if name.trim().is_empty() || cli.is_empty() {
        bail!("name and login command must not be empty");
    }
    if all()?.iter().any(|s| s.name.eq_ignore_ascii_case(name)) {
        bail!("{name} already exists. Edit {}", config_path()?.display());
    }
    let service = Service {
        name: name.into(),
        cli: cli.into(),
        list: None,
        check: check.map(Into::into),
        login: login.into(),
        switch: None,
        disabled: false,
        methods: BTreeMap::new(),
        add: vec![],
    };
    let entry = toml::to_string(&File {
        service: vec![service],
    })?;
    let path = config_path()?;
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(&entry);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, text)?;
    Ok(path)
}

fn shell(script: &str, account: &Account) -> Command {
    let mut c = Command::new("/bin/sh");
    c.args(["-c", script])
        .env("ACCOUNT", &account.name)
        .env("DETAIL", &account.detail)
        .env("KIND", &account.kind);
    c
}

fn capture(script: &str, account: &Account, timeout: Duration) -> Option<(bool, String)> {
    let mut child = shell(script, account)
        .env("AWS_PAGER", "")
        .env("CLOUDSDK_CORE_DISABLE_PROMPTS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    });
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().ok()? {
            return Some((status.success(), reader.join().ok()?));
        }
        if start.elapsed() > timeout {
            let _ = Command::new("/bin/kill")
                .args(["-9", "--", &format!("-{}", child.id())])
                .status();
            let _ = child.wait();
            return None;
        }
        thread::sleep(Duration::from_millis(15));
    }
}

fn clean(text: &str) -> String {
    let kept: String = text.chars().filter(|c| !c.is_control()).collect();
    kept.trim().into()
}

fn parse(listing: &str) -> Vec<Account> {
    let mut seen = HashSet::new();
    listing
        .lines()
        .filter_map(|line| {
            let mut cols = line.split('\t').map(clean);
            let mut next = || cols.next().unwrap_or_default();
            let (name, detail, state, kind) = (next(), next(), next(), next());
            let state = match state.as_str() {
                "active" => State::Active,
                "ok" => State::LoggedIn,
                "login" => State::LoginRequired,
                _ => State::Unknown,
            };
            let id = format!("{name}\t{detail}");
            let new = !name.is_empty() && seen.insert(id.clone());
            new.then_some(Account {
                id,
                name,
                detail,
                kind,
                state,
            })
        })
        .collect()
}

impl Service {
    pub fn accounts(&self) -> Vec<Account> {
        let Some(list) = &self.list else {
            return vec![Account::default()];
        };
        match capture(list, &Account::default(), TIMEOUT) {
            None => vec![Account::default()],
            Some((_, out)) => {
                let found = parse(&out);
                if found.is_empty() {
                    return vec![Account {
                        state: State::LoginRequired,
                        ..Account::default()
                    }];
                }
                found
            }
        }
    }

    pub fn method<'a>(&'a self, account: &'a Account) -> &'a str {
        self.methods.get(&account.kind).unwrap_or(&account.kind)
    }

    pub fn needs_check(&self, account: &Account) -> bool {
        self.check.is_some() && account.state == State::Unknown
    }

    pub fn checked(&self, mut account: Account) -> Account {
        let Some(check) = &self.check else {
            return account;
        };
        let Some((ok, out)) = capture(check, &account, TIMEOUT) else {
            return account;
        };
        account.state = if ok {
            State::LoggedIn
        } else {
            State::LoginRequired
        };
        let mut cols = out
            .lines()
            .next()
            .unwrap_or_default()
            .split('\t')
            .map(clean);
        let line = cols.next().unwrap_or_default();
        if self.list.is_none() {
            account.name = if ok { line } else { String::new() };
            account.kind = cols.next().filter(|_| ok).unwrap_or_default();
        } else {
            if !line.is_empty() {
                account.detail = line;
            }
            if ok && cols.next().as_deref() == Some("active") {
                account.state = State::Active;
            }
        }
        account
    }

    pub fn enter_script(&self, account: &Account) -> Option<&str> {
        let logged_in = matches!(account.state, State::LoggedIn | State::Active);
        match &self.switch {
            Some(switch) if logged_in => Some(switch),
            _ if account.kind == "key" => None,
            _ => Some(&self.login),
        }
    }
}

pub fn exec(script: &str, account: &Account, name: &str) -> Result<()> {
    let error = shell(&format!("PS4='$ '; set -x\n{script}"), account)
        .env("NAME", name)
        .exec();
    Err(error).context("cannot run the command")
}

pub fn valid_name(name: &str) -> Result<(), String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._-@+".contains(c);
    if name.is_empty() || name.starts_with('-') || !name.chars().all(allowed) {
        return Err("use letters, numbers and . _ - @ +".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(name: &str, list: Option<&str>, check: Option<&str>) -> Service {
        Service {
            name: name.into(),
            cli: "sh".into(),
            list: list.map(Into::into),
            check: check.map(Into::into),
            login: "true".into(),
            switch: None,
            disabled: false,
            methods: BTreeMap::new(),
            add: vec![],
        }
    }

    #[test]
    fn user_services_replace_or_extend_the_builtin_ones() {
        let got = merge(
            vec![service("AWS", None, None), service("GCP", None, None)],
            vec![service("aws", Some("x"), None), service("New", None, None)],
        );
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].list.as_deref(), Some("x"));
    }

    #[test]
    fn listing_reads_columns_and_drops_duplicates() {
        let got = parse("a\td\tactive\tk\nb\n\na\td\n");
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].state, got[0].kind.as_str()), (State::Active, "k"));
        assert_eq!(got[1].state, State::Unknown);
    }

    #[test]
    fn control_characters_never_reach_the_terminal() {
        let got = parse("a\u{1b}]0;x\u{7}\td\u{1b}[2J\n");
        assert_eq!(
            (got[0].name.as_str(), got[0].detail.as_str()),
            ("a]0;x", "d[2J")
        );
        let one = service("x", None, Some("printf 'me\\033[2J'")).checked(Account::default());
        assert_eq!(one.name, "me[2J");
    }

    #[test]
    fn no_accounts_still_offers_a_login() {
        let got = service("x", Some("true"), None).accounts();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].state, State::LoginRequired);
    }

    #[test]
    fn check_sets_the_state_and_names_a_single_account_service() {
        let ok = service("x", None, Some("echo me")).checked(Account::default());
        assert_eq!((ok.name.as_str(), ok.state), ("me", State::LoggedIn));
        let bad = service("x", None, Some("echo oops; exit 1")).checked(Account::default());
        assert_eq!((bad.name.as_str(), bad.state), ("", State::LoginRequired));
    }

    #[test]
    fn method_comes_from_the_kind_or_its_label() {
        let mut s = service("x", None, Some("printf 'me\\tChatGPT'"));
        s.methods.insert("sso".into(), "SSO".into());
        let got = s.checked(Account::default());
        assert_eq!((got.name.as_str(), s.method(&got)), ("me", "ChatGPT"));
        let sso = Account {
            kind: "sso".into(),
            ..Account::default()
        };
        assert_eq!(s.method(&sso), "SSO");
    }

    #[test]
    fn account_values_are_never_run_as_code() {
        let evil = Account {
            name: "$(echo pwned); echo pwned".into(),
            ..Account::default()
        };
        let got = capture("printf %s \"$ACCOUNT\"", &evil, TIMEOUT);
        assert_eq!(got, Some((true, evil.name)));
    }

    #[test]
    fn slow_commands_time_out_with_their_children() {
        let start = Instant::now();
        let limit = Duration::from_millis(100);
        assert_eq!(capture("sleep 9; true", &Account::default(), limit), None);
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_listed_account_can_be_marked_active_by_its_check() {
        let mut s = service("x", Some("true"), Some("printf '\\tactive\\n'"));
        let account = Account {
            detail: "d".into(),
            kind: "key".into(),
            ..Account::default()
        };
        assert_eq!(s.enter_script(&account), None);
        let got = s.checked(account);
        assert_eq!((got.detail.as_str(), got.state), ("d", State::Active));
        s.switch = Some("use".into());
        assert_eq!(s.enter_script(&got), Some("use"));
    }

    #[test]
    fn gcp_lists_each_configuration_that_has_an_account() {
        let dir = std::env::temp_dir().join(format!("acct-gcp-{}", std::process::id()));
        let configs = dir.join("configurations");
        std::fs::create_dir_all(&configs).unwrap();
        let write = |name: &str, text: &str| std::fs::write(configs.join(name), text).unwrap();
        write("config_default", "[core]\n");
        write(
            "config_dev",
            "[core]\nproject = p-dev\naccount = me@example.com\n[compute]\nregion = x\n",
        );
        write("config_prod", "[core]\naccount = me@example.com\n");
        write(
            "config_robot",
            "[core]\naccount = a@p.iam.gserviceaccount.com\nproject = p\n",
        );
        let builtin: File = toml::from_str(BUILTIN).unwrap();
        let script = format!(
            "CLOUDSDK_CONFIG='{}'\n{}",
            dir.display(),
            builtin.service[1].list.as_ref().unwrap()
        );
        let (_, out) = capture(&script, &Account::default(), TIMEOUT).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            out,
            "dev\tme@example.com p-dev\t\t\nprod\tme@example.com\t\t\n\
             robot\ta@p.iam.gserviceaccount.com p\t\tkey\n"
        );
    }

    #[test]
    fn aws_profiles_carry_their_login_kind() {
        let dir = std::env::temp_dir().join(format!("acct-aws-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config"),
            "[default]\nlogin_session = arn:aws:iam::111122223333:user/me\n\n\
             [profile team]\nsso_session = s\nsso_account_id = 444455556666\n\
             [sso-session s]\nsso_start_url = https://example.com\n[profile key]\nregion=x\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("creds"),
            "[key]\naws_secret_access_key = x\n[old]\n",
        )
        .unwrap();
        let builtin: File = toml::from_str(BUILTIN).unwrap();
        let script = format!(
            "AWS_CONFIG_FILE='{0}/config' AWS_SHARED_CREDENTIALS_FILE='{0}/creds'\n{1}",
            dir.display(),
            builtin.service[0].list.as_ref().unwrap()
        );
        let (_, out) = capture(&script, &Account::default(), TIMEOUT).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let got: Vec<_> = parse(&out)
            .into_iter()
            .map(|a| (a.name, a.detail, a.kind))
            .collect();
        let row = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
        assert_eq!(
            got,
            [
                row("default", "111122223333 me", ""),
                row("team", "444455556666", "sso"),
                row("key", "", "key"),
                row("old", "", "key"),
            ]
        );
    }
}
