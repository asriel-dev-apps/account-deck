use crate::service::{Account, Labels, Service, State, cache_path};
use anyhow::Result;
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::sync::mpsc::Sender;
use std::thread;

pub enum Msg {
    Listed(usize, Vec<Account>),
    Checked(usize, usize, Account),
}

pub struct Row {
    pub account: Account,
    pub pending: bool,
}

pub struct Group {
    pub service: Service,
    pub rows: Vec<Row>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Scope {
    All,
    Rename,
    Remove,
}

pub struct Deck {
    pub scope: Scope,
    pub groups: Vec<Group>,
    pub labels: Labels,
    pub filter: String,
    pub cursor: usize,
    pub moved: bool,
}

type Cache = HashMap<String, Vec<Account>>;

fn load_cache() -> Cache {
    cache_path()
        .ok()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn start(services: &[Service], tx: &Sender<Msg>) {
    for (g, service) in services.iter().cloned().enumerate() {
        let tx = tx.clone();
        thread::spawn(move || {
            let accounts = service.accounts();
            let _ = tx.send(Msg::Listed(g, accounts.clone()));
            for (i, account) in accounts.into_iter().enumerate() {
                if service.needs_check(&account) {
                    let (service, tx) = (service.clone(), tx.clone());
                    thread::spawn(move || {
                        let _ = tx.send(Msg::Checked(g, i, service.checked(account)));
                    });
                }
            }
        });
    }
}

impl Deck {
    pub fn new(services: Vec<Service>, filter: String, labels: Labels) -> Self {
        Deck {
            labels,
            ..Self::with_cache(services, filter, load_cache())
        }
    }

    fn with_cache(services: Vec<Service>, filter: String, mut cache: Cache) -> Self {
        let groups = services
            .into_iter()
            .map(|service| {
                let known = cache.remove(&service.name).unwrap_or_default();
                let known = if known.is_empty() {
                    vec![Account::default()]
                } else {
                    known
                };
                let rows = known
                    .into_iter()
                    .map(|account| Row {
                        account,
                        pending: true,
                    })
                    .collect();
                Group { service, rows }
            })
            .collect();
        Deck {
            scope: Scope::All,
            groups,
            labels: Labels::new(),
            filter,
            cursor: 0,
            moved: false,
        }
    }

    pub fn title(&self, service: &str, account: &Account) -> String {
        let label = self
            .labels
            .get(service)
            .and_then(|names| names.get(account.key()));
        match (label, account.name.as_str()) {
            (Some(label), "") => label.clone(),
            (Some(label), name) => format!("{label} ({name})"),
            (None, "") => "-".into(),
            (None, name) => name.into(),
        }
    }

    pub fn visible(&self) -> Vec<(&Group, &Row)> {
        let words: Vec<String> = self
            .filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        self.groups
            .iter()
            .flat_map(|g| g.rows.iter().map(move |r| (g, r)))
            .filter(|(g, r)| self.scope.covers(&g.service, &r.account))
            .filter(|(g, r)| {
                let title = self.title(&g.service.name, &r.account);
                let text = format!("{} {title} {}", g.service.name, r.account.detail);
                let text = text.to_lowercase();
                words.iter().all(|w| text.contains(w))
            })
            .collect()
    }

    fn selected_key(&self) -> Option<(String, String)> {
        let rows = self.visible();
        let (g, r) = rows.get(self.cursor)?;
        Some((g.service.name.clone(), r.account.id.clone()))
    }

    pub fn apply(&mut self, msg: Msg) {
        let on_manage = self.moved && self.cursor == self.visible().len();
        let key = self.selected_key().filter(|_| self.moved);
        match msg {
            Msg::Listed(g, accounts) => {
                let group = &mut self.groups[g];
                let old = std::mem::take(&mut group.rows);
                group.rows = accounts
                    .into_iter()
                    .map(|mut account| {
                        let pending = group.service.needs_check(&account);
                        let known = old.iter().map(|r| &r.account).find(|o| o.id == account.id);
                        if let (true, Some(known)) = (pending, known) {
                            account.state = known.state;
                            if account.name.is_empty() {
                                account.name = known.name.clone();
                            }
                            if group.service.list.is_none() {
                                account.kind = known.kind.clone();
                            }
                            if account.detail.is_empty() {
                                account.detail = known.detail.clone();
                            }
                        }
                        Row { account, pending }
                    })
                    .collect();
            }
            Msg::Checked(g, i, account) => {
                if let Some(row) = self.groups[g].rows.get_mut(i) {
                    *row = Row {
                        account,
                        pending: false,
                    };
                }
            }
        }
        let found = key.and_then(|k| {
            self.visible()
                .iter()
                .position(|(g, r)| g.service.name == k.0 && r.account.id == k.1)
        });
        self.cursor = match found {
            Some(i) => i,
            None if on_manage => self.visible().len(),
            None => self.cursor,
        };
        self.clamp();
    }

    pub fn move_by(&mut self, delta: isize) {
        self.moved = true;
        self.cursor = self.cursor.saturating_add_signed(delta);
        self.clamp();
    }

    pub fn len(&self) -> usize {
        self.visible().len() + usize::from(self.scope == Scope::All)
    }

    pub fn show(&mut self, scope: Scope) {
        self.scope = scope;
        self.filter.clear();
        (self.cursor, self.moved) = (0, false);
    }

    pub fn clamp(&mut self) {
        self.cursor = self.cursor.min(self.len().saturating_sub(1));
    }

    pub fn pending(&self) -> bool {
        self.groups.iter().any(Group::pending)
    }

    pub fn save(&self) -> Result<()> {
        let known: HashMap<&str, Vec<&Account>> = self
            .groups
            .iter()
            .map(|g| {
                let rows = g.rows.iter().map(|r| &r.account);
                (g.service.name.as_str(), rows.collect())
            })
            .collect();
        let path = cache_path()?;
        if let Some(dir) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?
            .write_all(&serde_json::to_vec(&known)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }
}

impl Scope {
    fn covers(self, service: &Service, account: &Account) -> bool {
        let logged_in = matches!(account.state, State::LoggedIn | State::Active);
        let exists = !account.id.is_empty() || logged_in;
        match self {
            Scope::All => true,
            Scope::Rename => exists,
            Scope::Remove => service.remove.is_some() && exists,
        }
    }
}

impl Group {
    pub fn pending(&self) -> bool {
        self.rows.iter().any(|r| r.pending)
    }
}

pub fn state_text(state: State) -> &'static str {
    match state {
        State::Unknown => "unknown",
        State::LoginRequired => "login required",
        State::LoggedIn => "logged in",
        State::Active => "active",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(name: &str) -> Service {
        Service {
            name: name.into(),
            cli: "sh".into(),
            list: Some("true".into()),
            check: Some("true".into()),
            login: "true".into(),
            switch: None,
            rename: None,
            remove: Some("true".into()),
            disabled: false,
            methods: Default::default(),
            add: vec![],
        }
    }

    fn account(name: &str, state: State) -> Account {
        Account {
            id: name.into(),
            name: name.into(),
            state,
            ..Account::default()
        }
    }

    fn deck() -> Deck {
        let cache = Cache::from([("A".into(), vec![account("one", State::LoggedIn)])]);
        Deck::with_cache(vec![service("A"), service("B")], String::new(), cache)
    }

    #[test]
    fn cached_accounts_show_before_any_result() {
        let d = deck();
        assert_eq!(d.visible().len(), 2);
        assert_eq!(d.visible()[0].1.account.name, "one");
        assert!(d.pending());
    }

    #[test]
    fn listing_keeps_the_last_state_and_drops_removed_accounts() {
        let mut d = deck();
        d.apply(Msg::Listed(
            0,
            vec![
                account("two", State::Unknown),
                account("one", State::Unknown),
            ],
        ));
        let states: Vec<_> = d.groups[0].rows.iter().map(|r| r.account.state).collect();
        assert_eq!(states, [State::Unknown, State::LoggedIn]);
        d.apply(Msg::Listed(0, vec![account("two", State::Unknown)]));
        assert_eq!(d.groups[0].rows.len(), 1);
    }

    #[test]
    fn cursor_follows_the_chosen_account_when_rows_arrive_above() {
        let mut d = deck();
        d.move_by(1);
        d.apply(Msg::Listed(
            0,
            vec![account("one", State::Active), account("two", State::Active)],
        ));
        assert_eq!(d.visible()[d.cursor].0.service.name, "B");
    }

    #[test]
    fn accounts_with_the_same_name_stay_separate() {
        let twin = |id: &str, state| Account {
            id: id.into(),
            detail: id.into(),
            ..account("same", state)
        };
        let mut d = deck();
        d.apply(Msg::Listed(
            0,
            vec![twin("x", State::LoggedIn), twin("y", State::LoginRequired)],
        ));
        d.move_by(1);
        d.apply(Msg::Listed(
            0,
            vec![
                twin("w", State::Unknown),
                twin("x", State::Unknown),
                twin("y", State::Unknown),
            ],
        ));
        let (_, row) = d.visible()[d.cursor];
        assert_eq!(row.account, twin("y", State::LoginRequired));
    }

    #[test]
    fn manage_row_stays_selected_while_rows_arrive() {
        let mut d = deck();
        d.move_by(99);
        d.apply(Msg::Listed(
            0,
            vec![account("one", State::Active), account("two", State::Active)],
        ));
        assert_eq!(d.cursor, d.visible().len());
    }

    #[test]
    fn only_real_accounts_can_be_renamed_or_removed() {
        let mut d = deck();
        d.show(Scope::Remove);
        assert_eq!(d.visible().len(), 1);
        d.show(Scope::Rename);
        assert_eq!(d.len(), 1);
    }

    #[test]
    fn a_label_is_shown_with_the_real_name_and_can_be_filtered() {
        let mut d = deck();
        let names = [("one".to_string(), "Work".to_string())];
        d.labels.insert("A".into(), names.into());
        let account = d.groups[0].rows[0].account.clone();
        assert_eq!(d.title("A", &account), "Work (one)");
        assert_eq!(d.title("B", &account), "one");
        d.filter = "work".into();
        assert_eq!(d.visible().len(), 1);
    }

    #[test]
    fn filter_matches_every_word_across_columns() {
        let mut d = deck();
        d.filter = "a ONE".into();
        assert_eq!(d.visible().len(), 1);
        d.filter = "b one".into();
        assert!(d.visible().is_empty());
    }
}
