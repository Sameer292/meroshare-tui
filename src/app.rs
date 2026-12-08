use std::io;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    DisableMouseCapture, EnableMouseCapture, KeyCode, KeyEvent, KeyModifiers, MouseEvent,
    MouseEventKind,
};
use crossterm::execute;

use crate::api::{self, PortfolioSummary};
use crate::db::{Account, Db};
use crate::issues::{self, Applicant, ApplicationState, ApplyResult, Catalog, Issue};
use crate::ui;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Dashboard,
    Accounts,
    Issues,
}

#[derive(Clone)]
pub enum RowState {
    Loading,
    Ok(PortfolioSummary),
    Err(String),
}

enum Msg {
    Account(u64, usize, Result<PortfolioSummary, String>),
    Profile(u64, Account),
    Verified(u64, Result<Account, String>),
    Done(u64),
    Catalog(u64, Catalog),
    Prepared(u64, Vec<Applicant>),
    Applied(i64, i64, ApplyResult),
    ApplyDone,
}

pub struct App {
    pub db: Db,
    auth: api::AuthCache,
    pub accounts: Vec<Account>,
    pub tab: Tab,
    pub rows: Vec<RowState>,
    pub selected: usize,
    pub accounts_selected: usize,
    pub detail: Option<usize>,
    pub detail_selected: usize,
    pub loading: bool,
    pub should_quit: bool,
    pub message: String,
    pub spin: u8,
    pub form: Option<FormState>,
    pub confirm_delete: Option<usize>,
    pub hide_amounts: bool,
    pub issues: Vec<Issue>,
    pub issues_selected: usize,
    pub issue_open: bool,
    pub applicants: Vec<Applicant>,
    pub applicant_selected: usize,
    pub quantity: String,
    pub apply_dialog: bool,
    pub issue_loading: bool,
    pub issues_loaded: bool,
    pub issue_errors: Vec<String>,
    pub preparing: bool,
    pub applying: bool,
    issue_generation: u64,
    fetch_generation: u64,
    form_generation: u64,
    rx: Receiver<Msg>,
    tx: Sender<Msg>,
    tick: Instant,
    last_fetch: Instant,
}

pub struct FormState {
    pub account_id: i64,
    pub saving: bool,
    pub fields: Vec<FormField>,
    pub focus: usize,
    pub error: Option<String>,
}

impl FormState {
    fn account(&self) -> Result<Account> {
        let vals: Vec<String> = self
            .fields
            .iter()
            .enumerate()
            .map(|(i, f)| {
                if i == 2 {
                    f.value.clone()
                } else {
                    f.value.trim().to_string()
                }
            })
            .collect();
        let client_id = vals[0]
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)
            .ok_or_else(|| anyhow::anyhow!("Client ID must be a positive number"))?;
        if vals[..3].iter().any(|v| v.is_empty()) {
            return Err(anyhow::anyhow!(
                "Client ID, username and password are required"
            ));
        }
        if !vals[4].is_empty()
            && (vals[4].len() != 4 || !vals[4].bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(anyhow::anyhow!("MPIN must be 4 digits, or leave it empty"));
        }
        Ok(Account {
            id: self.account_id,
            client_id,
            username: vals[1].clone(),
            password: vals[2].clone(),
            crn: vals[3].clone(),
            transaction_pin: vals[4].clone(),
            ..Account::default()
        })
    }
}

pub struct FormField {
    pub label: &'static str,
    pub value: String,
    pub secret: bool,
}

const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const POLL_INTERVAL: Duration = Duration::from_secs(30);

impl App {
    pub fn new(db: Db, accounts: Vec<Account>) -> Self {
        let (tx, rx) = mpsc::channel();
        let rows = vec![RowState::Loading; accounts.len()];
        App {
            db,
            auth: api::AuthCache::default(),
            accounts,
            tab: Tab::Dashboard,
            rows,
            selected: 0,
            accounts_selected: 0,
            detail: None,
            detail_selected: 0,
            loading: true,
            should_quit: false,
            message: String::new(),
            spin: 0,
            form: None,
            confirm_delete: None,
            hide_amounts: false,
            issues: Vec::new(),
            issues_selected: 0,
            issue_open: false,
            applicants: Vec::new(),
            applicant_selected: 0,
            quantity: String::new(),
            apply_dialog: false,
            issue_loading: false,
            issues_loaded: false,
            issue_errors: Vec::new(),
            preparing: false,
            applying: false,
            issue_generation: 0,
            fetch_generation: 0,
            form_generation: 0,
            rx,
            tx,
            tick: Instant::now(),
            last_fetch: Instant::now(),
        }
    }

    pub fn spinner(&self) -> char {
        SPINNER[(self.spin as usize) % SPINNER.len()]
    }

    pub fn tick(&mut self) {
        if self.tick.elapsed() >= Duration::from_millis(80) {
            self.spin = self.spin.wrapping_add(1);
            self.tick = Instant::now();
        }
        if !self.loading
            && !self.issue_loading
            && !self.preparing
            && !self.applying
            && self.last_fetch.elapsed() >= POLL_INTERVAL
        {
            self.start_fetch();
        }
        self.process_events();
    }

    pub fn start_fetch(&mut self) {
        if self.applying {
            return;
        }
        self.fetch_generation += 1;
        let generation = self.fetch_generation;
        self.last_fetch = Instant::now();
        self.loading = true;
        self.rows = vec![RowState::Loading; self.accounts.len()];
        let accounts = self.accounts.clone();
        let tx = self.tx.clone();
        let auth = self.auth.clone();
        thread::spawn(move || {
            for (i, acc) in accounts.iter().enumerate() {
                let result = (|| -> Result<PortfolioSummary> {
                    let base = std::env::var("BASE_URL")?;
                    let profile = api::verify_account(&auth, acc.clone(), &base)?;
                    let _ = tx.send(Msg::Profile(generation, profile.clone()));
                    api::fetch_account(&profile, &auth)
                })()
                .map_err(|e| e.to_string());
                let _ = tx.send(Msg::Account(generation, i, result));
            }
            let _ = tx.send(Msg::Done(generation));
        });
    }

    fn process_events(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Account(generation, i, result) if generation == self.fetch_generation => {
                    if let Some(row) = self.rows.get_mut(i) {
                        *row = match result {
                            Ok(p) => RowState::Ok(p),
                            Err(e) => RowState::Err(e),
                        };
                    }
                }
                Msg::Profile(generation, account) if generation == self.fetch_generation => {
                    if let Some(index) = self.accounts.iter().position(|a| a.id == account.id) {
                        if let Err(e) = self.db.save(&account) {
                            self.message = format!("Profile refreshed but could not be saved: {e}");
                        }
                        self.accounts[index] = account;
                    }
                }
                Msg::Verified(generation, result)
                    if generation == self.form_generation
                        && self.form.as_ref().is_some_and(|f| f.saving) =>
                {
                    match result.and_then(|account| {
                        self.save_verified_account(account)
                            .map_err(|e| e.to_string())
                    }) {
                        Ok(()) => {
                            self.form = None;
                            self.invalidate_issues();
                            self.start_fetch();
                        }
                        Err(e) => {
                            if let Some(form) = self.form.as_mut() {
                                form.saving = false;
                                form.error = Some(e);
                            }
                        }
                    }
                }
                Msg::Done(generation) if generation == self.fetch_generation => {
                    self.loading = false
                }
                Msg::Catalog(generation, catalog) if generation == self.issue_generation => {
                    self.issues = catalog.issues;
                    self.issue_errors = catalog.errors;
                    self.issue_loading = false;
                    self.issues_loaded = true;
                    self.issues_selected = self
                        .issues_selected
                        .min(self.issues.len().saturating_sub(1));
                }
                Msg::Prepared(generation, mut applicants)
                    if generation == self.issue_generation =>
                {
                    let id = self.issues[self.issues_selected].id;
                    match self.db.attempts(id) {
                        Ok(attempts) => {
                            for applicant in &mut applicants {
                                if let Some((_, status)) = attempts
                                    .iter()
                                    .find(|(demat, _)| *demat == applicant.account.demat)
                                {
                                    applicant.state = ApplicationState::Skipped(status.clone());
                                }
                            }
                        }
                        Err(e) => {
                            self.message = format!("Cannot read application history: {e}");
                            for a in &mut applicants {
                                a.state = ApplicationState::Skipped(
                                    "Application history unavailable".into(),
                                );
                            }
                        }
                    }
                    let mut seen = std::collections::HashSet::new();
                    for a in &mut applicants {
                        if !seen.insert(a.account.demat.clone()) {
                            a.state = ApplicationState::Skipped("Duplicate Demat account".into());
                        }
                    }
                    self.quantity = applicants
                        .iter()
                        .find_map(|a| a.details.as_ref())
                        .map(|d| d.min.to_string())
                        .unwrap_or_default();
                    self.applicants = applicants;
                    self.preparing = false;
                }
                Msg::Applied(account_id, issue_id, result) => {
                    if let Some(a) = self
                        .applicants
                        .iter_mut()
                        .find(|a| a.account.id == account_id)
                    {
                        let success = matches!(result, ApplyResult::Success);
                        let unknown = matches!(result, ApplyResult::Unknown);
                        if success {
                            if let Some(issue) = self.issues.iter_mut().find(|i| i.id == issue_id) {
                                issue.applied_accounts.insert(a.account.demat.clone());
                            }
                        }
                        if let Err(e) =
                            self.db
                                .finish_attempt(&a.account.demat, issue_id, success, unknown)
                        {
                            self.message = format!(
                                "Could not update application history: {e}; retry remains blocked"
                            );
                        }
                        a.state = match result {
                            ApplyResult::Success => ApplicationState::Applied,
                            ApplyResult::Rejected(e) => ApplicationState::Failed(e),
                            ApplyResult::Unknown => ApplicationState::Unknown,
                        };
                    }
                }
                Msg::ApplyDone => {
                    self.applying = false;
                    let successes = self
                        .applicants
                        .iter()
                        .filter(|a| matches!(a.state, ApplicationState::Applied))
                        .count();
                    self.message =
                        format!("Finished: {successes} applied. See each account's result.");
                }
                _ => {}
            }
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.kind == crossterm::event::KeyEventKind::Release {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q'))
        {
            self.should_quit = true;
            return;
        }
        if self.form.is_some() {
            self.handle_form_key(key);
            return;
        }
        if let Some(idx) = self.confirm_delete {
            self.handle_confirm_key(key, idx);
            return;
        }
        if self.apply_dialog {
            self.handle_apply_dialog_key(key);
            return;
        }
        if self.issue_open {
            self.handle_issue_key(key);
            return;
        }
        if self.detail.is_some() {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter | KeyCode::Char('h') => {
                    self.detail = None;
                }
                KeyCode::Char('s') => self.hide_amounts = !self.hide_amounts,
                KeyCode::Down | KeyCode::Char('j') => self.move_detail_selection(1),
                KeyCode::Up | KeyCode::Char('k') => self.move_detail_selection(-1),
                _ => {}
            }
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') | KeyCode::Char('q') => self.should_quit = true,
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Char('s') => self.hide_amounts = !self.hide_amounts,
            KeyCode::Char('r') => {
                if self.tab == Tab::Issues {
                    self.start_issue_fetch();
                } else {
                    self.start_fetch();
                }
            }
            KeyCode::Tab | KeyCode::BackTab => {
                let reverse =
                    key.code == KeyCode::BackTab || key.modifiers.contains(KeyModifiers::SHIFT);
                self.tab = match (self.tab, reverse) {
                    (Tab::Dashboard, false) | (Tab::Accounts, true) => Tab::Issues,
                    (Tab::Issues, false) | (Tab::Dashboard, true) => Tab::Accounts,
                    (Tab::Accounts, false) | (Tab::Issues, true) => Tab::Dashboard,
                };
                if self.tab == Tab::Issues && !self.issues_loaded {
                    self.start_issue_fetch();
                }
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Enter | KeyCode::Char('l')
                if self.tab == Tab::Dashboard
                    && matches!(self.rows.get(self.selected), Some(RowState::Ok(_))) =>
            {
                self.detail = Some(self.selected);
                self.detail_selected = 0;
            }
            KeyCode::Enter | KeyCode::Char('l') if self.tab == Tab::Issues => self.open_issue(),
            KeyCode::Char('a') if self.tab == Tab::Accounts && !self.applying => {
                self.open_account_form(None)
            }
            KeyCode::Char('e') if self.tab == Tab::Accounts && !self.applying => {
                if let Some(a) = self.accounts.get(self.accounts_selected).cloned() {
                    self.open_account_form(Some(a));
                }
            }
            KeyCode::Char('d')
                if self.tab == Tab::Accounts && !self.accounts.is_empty() && !self.applying =>
            {
                self.confirm_delete = Some(self.accounts_selected);
            }
            _ => {}
        }
    }

    fn move_selection(&mut self, delta: i32) {
        if self.tab == Tab::Issues && (self.applying || self.preparing) {
            return;
        }
        let len = match self.tab {
            Tab::Dashboard => self.rows.len(),
            Tab::Accounts => self.accounts.len(),
            Tab::Issues => self.issues.len(),
        };
        if len == 0 {
            return;
        }
        let sel = match self.tab {
            Tab::Dashboard => &mut self.selected,
            Tab::Accounts => &mut self.accounts_selected,
            Tab::Issues => &mut self.issues_selected,
        };
        let next = (*sel as i32 + delta).clamp(0, len as i32 - 1) as usize;
        let changed = *sel != next;
        *sel = next;
        if changed && self.tab == Tab::Issues {
            self.applicants.clear();
        }
    }

    fn move_detail_selection(&mut self, delta: i32) {
        let len = match self.detail.and_then(|idx| self.rows.get(idx)) {
            Some(RowState::Ok(p)) => p.holdings.len(),
            _ => return,
        };
        if len == 0 {
            return;
        }
        let next = (self.detail_selected as i32 + delta).clamp(0, len as i32 - 1) as usize;
        self.detail_selected = next;
    }

    fn on_mouse(&mut self, event: MouseEvent) {
        if self.form.is_some() || self.confirm_delete.is_some() || self.apply_dialog {
            return;
        }
        match event.kind {
            MouseEventKind::ScrollDown => {
                if self.issue_open {
                    self.move_applicant_selection(1);
                } else if self.detail.is_some() {
                    self.move_detail_selection(1);
                } else {
                    self.move_selection(1);
                }
            }
            MouseEventKind::ScrollUp => {
                if self.issue_open {
                    self.move_applicant_selection(-1);
                } else if self.detail.is_some() {
                    self.move_detail_selection(-1);
                } else {
                    self.move_selection(-1);
                }
            }
            _ => {}
        }
    }

    fn handle_confirm_key(&mut self, key: KeyEvent, idx: usize) {
        match key.code {
            KeyCode::Char('y') => {
                if let Some(acc) = self.accounts.get(idx) {
                    if let Err(e) = self.db.delete(acc.id) {
                        self.message = format!("Delete failed: {e}");
                        self.confirm_delete = None;
                        return;
                    }
                    self.message = format!("Deleted {}", acc.name);
                }
                self.accounts.remove(idx);
                self.invalidate_issues();
                if self.accounts_selected >= self.accounts.len() && !self.accounts.is_empty() {
                    self.accounts_selected = self.accounts.len() - 1;
                }
                self.confirm_delete = None;
                self.start_fetch();
            }
            KeyCode::Char('n') | KeyCode::Esc => self.confirm_delete = None,
            _ => {}
        }
    }

    fn handle_form_key(&mut self, key: KeyEvent) {
        let form = self.form.as_mut().unwrap();
        if form.saving {
            if key.code == KeyCode::Esc {
                self.form = None;
            }
            return;
        }
        match key.code {
            KeyCode::Esc => self.form = None,
            KeyCode::Tab | KeyCode::Down => {
                form.focus = (form.focus + 1) % form.fields.len();
            }
            KeyCode::Up | KeyCode::BackTab => {
                if form.focus == 0 {
                    form.focus = form.fields.len() - 1;
                } else {
                    form.focus -= 1;
                }
            }
            KeyCode::Backspace => {
                form.fields[form.focus].value.pop();
            }
            KeyCode::Enter if key.kind == crossterm::event::KeyEventKind::Press => {
                let account = match form.account() {
                    Ok(account) => account,
                    Err(e) => {
                        form.error = Some(e.to_string());
                        return;
                    }
                };
                let base = match std::env::var("BASE_URL") {
                    Ok(base) => base,
                    Err(_) => {
                        form.error = Some("BASE_URL must be set".into());
                        return;
                    }
                };
                form.saving = true;
                form.error = None;
                let generation = self.form_generation;
                let tx = self.tx.clone();
                let auth = self.auth.clone();
                thread::spawn(move || {
                    let result =
                        api::verify_account(&auth, account, &base).map_err(|e| e.to_string());
                    let _ = tx.send(Msg::Verified(generation, result));
                });
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                form.fields[form.focus].value.push(c);
            }
            _ => {}
        }
    }

    fn invalidate_issues(&mut self) {
        self.issue_generation += 1;
        self.issues_loaded = false;
        self.issue_loading = false;
        self.preparing = false;
        self.issue_open = false;
        self.apply_dialog = false;
        self.applicants.clear();
    }

    pub fn start_issue_fetch(&mut self) {
        if self.issue_loading || self.preparing || self.applying {
            return;
        }
        let base = match std::env::var("BASE_URL") {
            Ok(base) => base,
            Err(_) => {
                self.message = "BASE_URL must be set".into();
                return;
            }
        };
        self.issue_generation += 1;
        let generation = self.issue_generation;
        self.issue_loading = true;
        self.issue_errors.clear();
        self.applicants.clear();
        self.quantity.clear();
        self.issues.clear();
        self.issue_open = false;
        let accounts = self.accounts.clone();
        let tx = self.tx.clone();
        let auth = self.auth.clone();
        thread::spawn(move || {
            let _ = tx.send(Msg::Catalog(
                generation,
                issues::discover(&accounts, &base, &auth),
            ));
        });
    }

    fn open_issue(&mut self) {
        if self.issue_loading {
            return;
        }
        if self.preparing || self.applying || !self.applicants.is_empty() {
            self.issue_open = true;
            return;
        }
        let Some(issue) = self.issues.get(self.issues_selected) else {
            return;
        };
        let id = issue.id;
        let base = match std::env::var("BASE_URL") {
            Ok(base) => base,
            Err(_) => {
                self.message = "BASE_URL must be set".into();
                return;
            }
        };
        self.issue_generation += 1;
        let generation = self.issue_generation;
        self.issue_open = true;
        self.preparing = true;
        self.applicants.clear();
        self.applicant_selected = 0;
        self.quantity.clear();
        self.message.clear();
        let accounts = self.accounts.clone();
        let tx = self.tx.clone();
        let auth = self.auth.clone();
        thread::spawn(move || {
            let applicants = accounts
                .into_iter()
                .map(|a| issues::prepare(a, id, &base, &auth))
                .collect();
            let _ = tx.send(Msg::Prepared(generation, applicants));
        });
    }

    fn move_applicant_selection(&mut self, delta: i32) {
        self.applicant_selected = (self.applicant_selected as i32 + delta)
            .clamp(0, self.applicants.len().saturating_sub(1) as i32)
            as usize;
    }

    fn handle_issue_key(&mut self, key: KeyEvent) {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter | KeyCode::Char('h') => {
                self.issue_open = false
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_applicant_selection(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_applicant_selection(-1),
            KeyCode::Char('s') => self.hide_amounts = !self.hide_amounts,
            KeyCode::Char('b') if !self.applying => {
                if let Some(a) = self.applicants.get_mut(self.applicant_selected) {
                    if matches!(a.state, ApplicationState::Ready) && !a.banks.is_empty() {
                        a.bank_selected = Some(
                            a.bank_selected
                                .map(|n| (n + 1) % a.banks.len())
                                .unwrap_or(0),
                        );
                    }
                }
            }
            KeyCode::Char('a')
                if key.kind == crossterm::event::KeyEventKind::Press
                    && !self.applying
                    && !self.preparing =>
            {
                if self
                    .applicants
                    .iter()
                    .any(|a| matches!(a.state, ApplicationState::Ready))
                {
                    self.apply_dialog = true;
                    self.message.clear();
                } else {
                    self.message = "No eligible accounts ready to apply".into();
                }
            }
            _ => {}
        }
    }

    fn handle_apply_dialog_key(&mut self, key: KeyEvent) {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        match key.code {
            KeyCode::Esc => self.apply_dialog = false,
            KeyCode::Backspace => {
                self.quantity.pop();
            }
            KeyCode::Char(c) if c.is_ascii_digit() && self.quantity.len() < 12 => {
                self.quantity.push(c)
            }
            KeyCode::Enter if key.kind == crossterm::event::KeyEventKind::Press => {
                self.start_apply()
            }
            _ => {}
        }
    }

    fn start_apply(&mut self) {
        let base = match std::env::var("BASE_URL") {
            Ok(base) => base,
            Err(_) => {
                self.message = "BASE_URL must be set".into();
                return;
            }
        };
        self.start_apply_at(base);
    }

    fn start_apply_at(&mut self, base: String) {
        if self.applying || self.preparing {
            return;
        }
        let Some(issue) = self.issues.get(self.issues_selected) else {
            return;
        };
        let issue_id = issue.id;
        let quantity = match self.quantity.parse::<u64>() {
            Ok(n) if n > 0 => n,
            _ => {
                self.message = "Enter a positive number of units".into();
                return;
            }
        };
        let mut targets = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for a in &self.applicants {
            if !matches!(a.state, ApplicationState::Ready) {
                continue;
            }
            let Some(bank) = a.bank_selected.and_then(|n| a.banks.get(n)) else {
                self.message = format!("Select a bank for {} with b", a.account.name);
                return;
            };
            let Some(details) = &a.details else {
                self.message = "Issue details unavailable".into();
                return;
            };
            if let Err(e) = details.validate(quantity) {
                self.message = format!("{}: {e}", a.account.name);
                return;
            }
            if seen.insert(a.account.demat.clone()) {
                targets.push((a.account.clone(), bank.clone()));
            }
        }
        if targets.is_empty() {
            self.message = "No eligible accounts ready to apply".into();
            return;
        }
        let demats = targets
            .iter()
            .map(|(a, _)| a.demat.clone())
            .collect::<Vec<_>>();
        if let Err(e) = self.db.record_attempts(&demats, issue_id) {
            self.message =
                format!("Cannot record applications (duplicate attempt or database error): {e}");
            return;
        }
        for a in &mut self.applicants {
            if matches!(a.state, ApplicationState::Ready) {
                a.state = if targets.iter().any(|(target, _)| target.id == a.account.id) {
                    ApplicationState::Submitting
                } else {
                    ApplicationState::Skipped("Duplicate Demat account".into())
                };
            }
        }
        self.apply_dialog = false;
        self.applying = true;
        self.message = format!("Applying {quantity} units per account…");
        let tx = self.tx.clone();
        let auth = self.auth.clone();
        thread::spawn(move || {
            for (account, bank) in targets {
                let result = issues::apply(&account, &bank, issue_id, quantity, &base, &auth);
                let _ = tx.send(Msg::Applied(account.id, issue_id, result));
            }
            let _ = tx.send(Msg::ApplyDone);
        });
    }

    fn save_verified_account(&mut self, mut account: Account) -> Result<()> {
        let accounts = self.db.list()?;
        if accounts
            .iter()
            .any(|a| a.id != account.id && a.demat == account.demat)
        {
            return Err(anyhow::anyhow!(
                "This Demat is already added; edit the existing account"
            ));
        }
        account.id = self.db.save(&account)?;
        if let Some(form) = self.form.as_mut() {
            form.account_id = account.id;
        }
        self.accounts = self.db.list()?;
        self.accounts_selected = self
            .accounts
            .iter()
            .position(|a| a.id == account.id)
            .unwrap_or(0);
        self.message = format!("Saved {}", account.name);
        Ok(())
    }

    fn open_account_form(&mut self, account: Option<Account>) {
        self.form_generation += 1;
        let id = account.as_ref().map(|a| a.id).unwrap_or(0);
        let values = account
            .map(|a| {
                vec![
                    a.client_id.to_string(),
                    a.username,
                    a.password,
                    a.crn,
                    a.transaction_pin,
                ]
            })
            .unwrap_or_else(|| vec![String::new(); 5]);
        let labels = ["Client ID", "Username", "Password", "CRN", "MPIN"];
        self.form = Some(FormState {
            account_id: id,
            saving: false,
            fields: labels
                .into_iter()
                .zip(values)
                .enumerate()
                .map(|(i, (label, value))| FormField {
                    label,
                    value,
                    secret: matches!(i, 2..=4),
                })
                .collect(),
            focus: if id == 0 { 0 } else { 3 },
            error: None,
        });
    }

    pub fn run(&mut self, terminal: &mut ratatui::DefaultTerminal) -> Result<()> {
        execute!(io::stdout(), EnableMouseCapture)?;
        let result = self.run_loop(terminal);
        execute!(io::stdout(), DisableMouseCapture)?;
        result
    }

    fn run_loop(&mut self, terminal: &mut ratatui::DefaultTerminal) -> Result<()> {
        loop {
            terminal.draw(|f| ui::render(f, self))?;
            if crossterm::event::poll(Duration::from_millis(50))? {
                match crossterm::event::read()? {
                    crossterm::event::Event::Key(key) => self.on_key(key),
                    crossterm::event::Event::Mouse(mouse) => self.on_mouse(mouse),
                    _ => {}
                }
            }
            self.tick();
            if self.should_quit {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::{account, memory_db};
    use crate::issues::tests::{batch_mock, test_bank, test_details, test_issue};
    use ratatui::{backend::TestBackend, Terminal};

    fn applicant(id: i64) -> Applicant {
        let mut a = account();
        a.id = id;
        a.name = format!("Account {id}");
        if id == 2 {
            a.username = "01234568".into();
            a.demat = "1301000001234568".into();
        }
        Applicant {
            account: a,
            details: Some(test_details()),
            banks: vec![test_bank()],
            bank_selected: Some(0),
            state: ApplicationState::Ready,
        }
    }

    fn issue_app() -> App {
        let mut app = App::new(memory_db(), vec![account()]);
        app.tab = Tab::Issues;
        app.issues = vec![test_issue()];
        app.issues_loaded = true;
        app.issue_open = true;
        app.quantity = "10".into();
        app.applicants = vec![applicant(1), applicant(2), applicant(3)];
        app
    }

    #[test]
    fn one_action_applies_all_unique_accounts_and_keeps_independent_results() {
        let (base, server) = batch_mock();
        let mut app = issue_app();
        app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert!(app.apply_dialog);
        assert!(!app.applying);
        assert!(app.db.attempts(794).unwrap().is_empty());
        app.start_apply_at(base.clone());
        assert!(!app.apply_dialog);
        assert!(app.applying);
        assert!(matches!(
            app.applicants[0].state,
            ApplicationState::Submitting
        ));
        assert!(matches!(
            app.applicants[2].state,
            ApplicationState::Skipped(_)
        ));
        assert_eq!(app.db.attempts(794).unwrap().len(), 2);
        app.start_apply_at(base); // A repeated key must not start another batch.
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.applying && Instant::now() < deadline {
            app.process_events();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!app.applying);
        assert!(matches!(app.applicants[0].state, ApplicationState::Applied));
        assert!(matches!(
            app.applicants[1].state,
            ApplicationState::Failed(_)
        ));
        assert_eq!(app.db.attempts(794).unwrap().len(), 1);
        assert_eq!(app.issues[0].applied_accounts.len(), 1);
        assert!(app.issues[0]
            .applied_accounts
            .contains(&app.applicants[0].account.demat));
        let requests = server.join().unwrap();
        let applications = requests
            .iter()
            .filter(|(p, _)| p.ends_with("/share/apply"))
            .collect::<Vec<_>>();
        assert_eq!(applications.len(), 2);
        assert_eq!(applications[0].1["boid"], "01234567");
        assert_eq!(applications[1].1["boid"], "01234568");
    }

    #[test]
    fn invalid_units_and_unselected_banks_prevent_the_whole_batch() {
        let mut app = issue_app();
        app.apply_dialog = true;
        app.quantity = "11".into();
        app.start_apply_at("http://127.0.0.1:1".into());
        assert!(!app.applying);
        assert!(app.message.contains("multiples of 10"));
        assert!(app.apply_dialog);
        app.quantity = "10".into();
        app.applicants[1].bank_selected = None;
        app.start_apply_at("http://127.0.0.1:1".into());
        assert!(!app.applying);
        assert!(app.message.contains("Select a bank for Account 2"));
        assert!(app.db.attempts(794).unwrap().is_empty());
    }

    #[test]
    fn unknown_results_stay_blocked_after_refresh() {
        let mut app = issue_app();
        let demat = app.applicants[0].account.demat.clone();
        app.db.record_attempts(&[demat], 794).unwrap();
        app.tx
            .send(Msg::Applied(1, 794, ApplyResult::Unknown))
            .unwrap();
        app.process_events();
        assert!(matches!(app.applicants[0].state, ApplicationState::Unknown));
        let prepared = vec![applicant(1), applicant(2), applicant(3)];
        app.tx
            .send(Msg::Prepared(app.issue_generation, prepared))
            .unwrap();
        app.process_events();
        assert!(matches!(
            app.applicants[0].state,
            ApplicationState::Skipped(_)
        ));
        assert!(app.applicants[0].state.label().contains("Outcome unknown"));
        assert!(matches!(app.applicants[1].state, ApplicationState::Ready));
        assert!(matches!(
            app.applicants[2].state,
            ApplicationState::Skipped(_)
        ));
    }

    #[test]
    fn stale_worker_responses_cannot_replace_current_accounts() {
        let mut app = issue_app();
        app.fetch_generation = 2;
        app.tx
            .send(Msg::Account(1, 0, Err("stale".into())))
            .unwrap();
        app.tx.send(Msg::Done(1)).unwrap();
        app.tx.send(Msg::Prepared(1, vec![])).unwrap();
        app.process_events();
        assert!(app.loading);
        assert!(matches!(app.rows[0], RowState::Loading));
        assert_eq!(app.applicants.len(), 3);
    }

    #[test]
    fn units_are_only_edited_in_the_apply_dialog_and_escape_cancels() {
        let mut app = issue_app();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.on_key(key(KeyCode::Char('2')));
        assert_eq!(app.quantity, "10");
        app.on_key(key(KeyCode::Char('a')));
        assert!(app.apply_dialog);
        app.on_key(key(KeyCode::Backspace));
        app.on_key(key(KeyCode::Backspace));
        app.on_key(key(KeyCode::Char('2')));
        app.on_key(key(KeyCode::Char('0')));
        assert_eq!(app.quantity, "20");
        app.on_key(key(KeyCode::Esc));
        assert!(!app.apply_dialog);
        assert!(app.issue_open);
        assert!(!app.applying);
        assert!(app.db.attempts(794).unwrap().is_empty());
    }

    #[test]
    fn tab_and_shift_tab_cycle_in_both_directions() {
        let mut app = issue_app();
        app.issue_open = false;
        app.tab = Tab::Dashboard;
        for expected in [Tab::Accounts, Tab::Issues, Tab::Dashboard] {
            app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
            assert!(app.tab == expected);
        }
        for expected in [Tab::Issues, Tab::Accounts, Tab::Dashboard] {
            app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
            assert!(app.tab == expected);
        }
        app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT));
        assert!(app.tab == Tab::Accounts);
        app.open_account_form(Some(account()));
        let focus = app.form.as_ref().unwrap().focus;
        app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        let fields = app.form.as_ref().unwrap().fields.len();
        assert_eq!(
            app.form.as_ref().unwrap().focus,
            (focus + fields - 1) % fields
        );
    }

    #[test]
    fn applied_counts_and_padded_rows_render_after_scrolling() {
        let mut app = issue_app();
        for selected in 0..app.applicants.len() {
            app.applicant_selected = selected;
            let rendered = screen(&app, 120, 24);
            let name = &app.applicants[selected].account.name;
            let row = rendered.lines().find(|line| {
                line.contains(name) && line.contains("Test bank") && line.contains("Ready")
            });
            assert!(
                row.is_some(),
                "Selected account name must retain its first character: {name}\n{rendered}"
            );
        }
        app.issue_open = false;
        app.issues[0].applied_accounts.insert(account().demat);
        let rendered = screen(&app, 120, 40);
        assert!(rendered.contains("Applied"));
        assert!(rendered.contains("1/1"));
        app.issue_errors.push("Account could not be checked".into());
        assert!(screen(&app, 120, 40).contains("1/1?"));
    }

    #[test]
    fn account_form_only_requires_login_fields_and_preserves_password_spaces() {
        let mut app = App::new(memory_db(), vec![]);
        app.open_account_form(None);
        let form = app.form.as_mut().unwrap();
        assert_eq!(
            form.fields.iter().map(|f| f.label).collect::<Vec<_>>(),
            ["Client ID", "Username", "Password", "CRN", "MPIN"]
        );
        for (field, value) in
            form.fields
                .iter_mut()
                .zip(["1", "01234567", " password with spaces ", "", ""])
        {
            field.value = value.into();
        }
        let account = form.account().unwrap();
        assert_eq!(account.password, " password with spaces ");
        assert!(account.demat.is_empty());
        assert!(account.crn.is_empty());
        assert!(account.transaction_pin.is_empty());
        form.fields[3].value = "crn".into();
        assert_eq!(form.account().unwrap().crn, "crn");
        form.fields[3].value.clear();
        form.fields[4].value = "0123".into();
        assert_eq!(form.account().unwrap().transaction_pin, "0123");
        form.fields[4].value = "bad".into();
        assert!(form.account().is_err());
    }

    #[test]
    fn verified_account_profile_is_saved_and_duplicate_demats_are_rejected() {
        let mut app = App::new(memory_db(), vec![]);
        app.open_account_form(None);
        app.save_verified_account(account()).unwrap();
        let saved = app.db.list().unwrap().remove(0);
        assert_eq!(saved.email, "test@example.invalid");
        assert_eq!(saved.contact, "9800000000");
        assert_eq!(saved.expires_at, "2027-12-08");
        assert!(saved.id > 0);
        assert!(app.save_verified_account(account()).is_err());
        let mut edited = saved;
        edited.crn.clear();
        edited.transaction_pin.clear();
        app.save_verified_account(edited).unwrap();
        assert_eq!(app.accounts.len(), 1);
        assert!(app.accounts[0].crn.is_empty());
    }

    #[test]
    fn failed_and_cancelled_account_verification_cannot_write_accounts() {
        let mut app = App::new(memory_db(), vec![]);
        app.open_account_form(None);
        app.form.as_mut().unwrap().saving = true;
        app.form.as_mut().unwrap().fields[1].value = "keep username".into();
        app.tx
            .send(Msg::Verified(
                app.form_generation,
                Err("Login failed".into()),
            ))
            .unwrap();
        app.process_events();
        let form = app.form.as_ref().unwrap();
        assert!(!form.saving);
        assert_eq!(form.error.as_deref(), Some("Login failed"));
        assert_eq!(form.fields[1].value, "keep username");
        assert!(app.db.list().unwrap().is_empty());
        app.form.as_mut().unwrap().saving = true;
        let generation = app.form_generation;
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.tx
            .send(Msg::Verified(generation, Ok(account())))
            .unwrap();
        app.process_events();
        assert!(app.form.is_none());
        assert!(app.db.list().unwrap().is_empty());
        app.open_account_form(None);
        app.form.as_mut().unwrap().saving = true;
        app.tx
            .send(Msg::Verified(generation, Ok(account())))
            .unwrap();
        app.process_events();
        assert!(app.db.list().unwrap().is_empty());
        assert!(app.form.as_ref().unwrap().saving);
    }

    #[test]
    fn saved_profile_remains_visible_when_portfolio_loading_fails() {
        let mut app = App::new(memory_db(), vec![account()]);
        app.tab = Tab::Accounts;
        app.rows[0] = RowState::Err("Portfolio unavailable".into());
        let rendered = screen(&app, 160, 40);
        for value in [
            "test@example.invalid",
            "9800000000",
            "2027-12-08",
            "2027-07-01",
            "2027-03-08",
            "Portfolio unavailable",
        ] {
            assert!(
                rendered.contains(value),
                "{value} must be visible independently of portfolio loading"
            );
        }
        assert!(!rendered.contains("test-password"));
    }

    fn screen(app: &App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| ui::render(f, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn issues_and_account_forms_render_with_secrets_masked() {
        let mut app = issue_app();
        for (width, height) in [(120, 40), (80, 24), (40, 16)] {
            let rendered = screen(&app, width, height);
            assert!(rendered.contains("Issue Details"));
            assert!(!rendered.contains("test-crn"));
            assert!(!rendered.contains("test-password"));
        }
        let rendered = screen(&app, 120, 40);
        assert!(rendered.contains("a: Apply to 3 ready accounts"));
        assert!(!rendered.contains("Units per account:"));
        assert!(!rendered.contains("Prospectus"));
        let selected_row = rendered
            .lines()
            .find(|line| line.contains("Test bank") && line.contains("Ready"))
            .unwrap();
        assert!(selected_row.contains("Account 1"), "{selected_row}");
        app.apply_dialog = true;
        let rendered = screen(&app, 120, 40);
        assert!(rendered.contains("Units per account: [10]"));
        assert!(rendered.contains("3,000.00"));
        assert!(rendered.contains("Enter: submit applications"));
        app.hide_amounts = true;
        assert!(!screen(&app, 120, 40).contains("3,000.00"));
        app.apply_dialog = false;
        app.issue_open = false;
        app.tab = Tab::Accounts;
        let mut a = account();
        a.transaction_pin = "9876".into();
        app.open_account_form(Some(a));
        let rendered = screen(&app, 80, 24);
        assert!(rendered.contains("CRN"));
        assert!(rendered.contains("MPIN"));
        assert!(!rendered.contains("test-crn"));
        assert!(!rendered.contains("test-password"));
        assert!(!rendered.contains("9876"));
    }
}
