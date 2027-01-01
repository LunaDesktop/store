//! Stan aplikacji, scalanie danych i pętla klatki Luna Store.
//!
//! Podział jest ten sam co w innych aplikacjach Luny: dane i akcje żyją tutaj,
//! a rysowanie/obsługa wejścia w [`crate::ui`]. Dzięki temu filtrowanie,
//! scalanie stanu instalacji i akcje da się testować bez okna.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use libluna_core::{Point, ThemeSettings};
use libluna_i18n::LunaI18n;
use libluna_platform::{run as run_app, AppConfig, Frame};
use libluna_widgets::{
    AlertDialog, BottomSheet, Entry, EntryIcon, IconName, Menu, MenuEntry, NavEntry, NavList,
    PasswordEntry, ScrollArea, StatusIcon, StatusPage, Toast, ViewMode, WindowControl,
};

use crate::backends::valid_package;
use crate::cache;
use crate::config::{Privilege, RepoConfig, StoreConfig};
use crate::model::{compare_versions, package_key, BackendKind, Package, RawPackage};
use crate::rollback::{self, Candidate};
use crate::updater;
use crate::worker::{ActionKind, BulkAction, Job, JobResult, JobRunner};

/// Strona główna lub jedno źródło pakietów.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Page {
    Featured,
    All,
    Installed,
    Updates,
    /// Wtyczki Lua z kategoriami (Widgets, System, Media, …).
    Plugins,
    /// Podgląd operacji w tle (daemon aktualizacji, dziennik, historia).
    Status,
    Source(String),
}

impl Page {
    pub fn source(&self) -> Option<&str> {
        match self {
            Page::Source(id) => Some(id),
            _ => None,
        }
    }
}

/// Stan jednego źródła (repozytorium/menedżera).
#[derive(Debug, Clone)]
pub struct RepoState {
    pub cfg: RepoConfig,
    pub catalog_loaded: bool,
    pub status_loaded: bool,
    pub catalog_count: usize,
    pub last_refresh: Option<SystemTime>,
    /// Błąd pobrania katalogu.
    pub error: Option<String>,
    /// Błąd odczytu stanu instalacji/aktualizacji.
    pub status_error: Option<String>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ViewSignature {
    version: u64,
    page: Page,
    query: String,
}

/// Zakończona operacja widoczna na stronie „Status”.
#[derive(Debug, Clone)]
pub struct OpRecord {
    pub kind: ActionKind,
    pub name: String,
    pub success: bool,
    pub detail: Option<String>,
    pub finished: SystemTime,
}

/// Co ma się stać po podaniu hasła administratora.
#[derive(Debug, Clone)]
pub enum PendingAuth {
    Action {
        package: Box<Package>,
        kind: ActionKind,
    },
    UpdateAll,
    /// Instalacja/aktualizacja zaznaczonych pakietów jednym hasłem.
    InstallMany(Vec<Package>),
    /// Przywrócenie starszej wersji po podaniu hasła.
    Rollback {
        package: Box<Package>,
        candidate: Candidate,
    },
}

/// Modalne okno hasła administratora (gdy `pkexec` nie jest setuid).
pub struct AuthPrompt {
    pub pending: PendingAuth,
    pub password: PasswordEntry,
    pub error: Option<String>,
}

impl AuthPrompt {
    pub fn new(pending: PendingAuth, error: Option<String>) -> Self {
        let i18n = crate::i18n::new("en");
        Self::with_i18n(pending, error, &i18n)
    }

    pub fn with_i18n(pending: PendingAuth, error: Option<String>, i18n: &LunaI18n) -> Self {
        let mut password = PasswordEntry::new(i18n.tr("Administrator password").to_owned());
        password.set_focused(true);
        Self {
            pending,
            password,
            error,
        }
    }
}

/// Modalne okno potwierdzenia rollbacku.
pub struct RollbackPrompt {
    pub package: Package,
    pub candidate: Candidate,
    pub dialog: AlertDialog,
}

/// Zmiany, które trzeba zastosować do `Frame` po obsłudze zdarzeń.
#[derive(Debug, Default)]
pub struct Pending {
    pub close: bool,
    pub minimize: bool,
    pub maximize: bool,
    pub begin_move: bool,
}

/// Stan aplikacji.
pub struct App {
    /// Instancja tłumaczeń należąca do aplikacji (nie do biblioteki).
    i18n: Rc<RefCell<LunaI18n>>,
    pub config: StoreConfig,
    pub repos: Vec<RepoState>,
    pub page: Page,
    /// Filtr kategorii na stronie „Plugins” (kanoniczna nazwa, np. `Widgets`).
    pub plugin_category: Option<String>,
    pub nav: NavList,
    pub nav_pages: Vec<Option<Page>>,
    /// Czy pasek boczny jest widoczny (przełącznik w headerbarze).
    pub sidebar_visible: bool,
    /// Menu ☰ w headerbarze.
    pub menu: Menu,
    pub menu_open: bool,
    /// Siatka albo lista (przełącznik w headerbarze).
    pub view_mode: ViewMode,
    pub search: Entry,
    /// Czy pole wyszukiwania jest pokazane (przycisk lupy jak w Luna Files).
    pub search_active: bool,
    /// Tryb zaznaczania wielu pakietów (przycisk ✓ w headerbarze).
    pub select_mode: bool,
    /// Klucze zaznaczonych pakietów (`Package::key`).
    pub selection: HashSet<String>,
    pub scroll: ScrollArea,
    pub packages: Vec<Package>,
    pub view: Vec<usize>,
    pub data_version: u64,
    pub dirty: bool,
    view_signature: Option<ViewSignature>,
    /// Liczba trwających zadań na źródło (katalog/status/opis).
    pub loading: HashMap<String, usize>,
    /// Etykieta trwającej instalacji/usuwania/aktualizacji.
    pub working: Option<String>,
    pub selected: Option<String>,
    /// Pakiet do otwarcia po wczytaniu katalogów (CLI `--package`, np. z launchera).
    pending_open: Option<String>,
    pub confirm_remove: bool,
    pub sheet: BottomSheet,
    /// Okno „O aplikacji”.
    pub about: Option<AlertDialog>,
    /// Okno „Konfiguracja repozytorium”.
    pub config_info: Option<AlertDialog>,
    /// Potwierdzenie „Aktualizuj wszystko” (z informacją o haśle).
    pub confirm_update_all: Option<AlertDialog>,
    /// Potwierdzenie przywrócenia starszej wersji.
    pub rollback: Option<RollbackPrompt>,
    /// Ogólne okno informacyjne (np. uprawnienia Flatpaka).
    pub info: Option<AlertDialog>,
    /// Modalne okno hasła administratora (fallback bez sprawnego pkexec).
    pub auth: Option<AuthPrompt>,
    /// Ostatnia operacja oczekująca na hasło (do ponownego pytania).
    pub last_auth: Option<PendingAuth>,
    /// Historia zakończonych operacji (strona „Status”).
    pub op_history: Vec<OpRecord>,
    /// Liczba aktualizacji, o których już powiadomiliśmy (żeby nie spamować).
    notified_updates: usize,
    /// Czas modyfikacji `updates-state.json` ostatnio widziany przez Sklep.
    daemon_state_mtime: Option<SystemTime>,
    /// Kiedy ostatnio sprawdzono, czy daemon zapisał nowszy stan.
    daemon_check_at: Instant,
    /// Ogon dziennika operacji (odświeżany w `tick`).
    pub op_log: Vec<String>,
    log_read_at: Instant,
    /// Kiedy ostatnio wykonano automatyczny sync (start / ręczne odświeżenie).
    last_sync: Instant,
    /// Kiedy zaczął się trwający proces (do licznika na stronie Status).
    pub op_started: Option<Instant>,
    /// Czy trwa operacja zapisana w cache (np. pkexec po restarcie UI).
    pub background: bool,
    pub toast: Toast,
    pub toast_until: Option<Instant>,
    pub spinner: f64,
    pub pending: Pending,
    pub hover_control: Option<WindowControl>,
    /// Ostatnia pozycja kursora — podświetlenie przycisków w dialogach.
    pub pointer: Option<Point>,
    pub hover_card: Option<usize>,
    pub hover_action: bool,
    pub hover_refresh: bool,
    pub hover_search: bool,
    pub hover_select: bool,
    pub hover_install_all: bool,
    pub hover_clear_selection: bool,
    pub hover_sidebar: bool,
    pub hover_menu: bool,
    pub hover_back: bool,
    pub hover_forward: bool,
    pub hover_view: bool,
    pub hover_update_all: bool,
    pub clipboard_text: Option<String>,
    pub paste_requested: bool,
    pub title: String,
    started: bool,
    /// Historia nawigacji (Wstecz/Dalej jak w Luna Files).
    history: Vec<Page>,
    history_pos: usize,
    pub(crate) raw: HashMap<String, Vec<RawPackage>>,
    pub(crate) installed: HashMap<String, HashMap<String, String>>,
    pub(crate) updates: HashMap<String, HashMap<String, String>>,
    descriptions: HashMap<String, String>,
    index: HashMap<String, usize>,
    runner: JobRunner,
}

impl App {
    pub fn new() -> Self {
        Self::from_config(StoreConfig::load())
    }

    pub fn from_config(config: StoreConfig) -> Self {
        Self::with_i18n(config, Rc::new(RefCell::new(crate::i18n::new("en"))))
    }

    /// Aplikacja z własną instancją tłumaczeń — język wybiera aplikacja.
    pub fn with_i18n(config: StoreConfig, i18n: Rc<RefCell<LunaI18n>>) -> Self {
        let mut repos = Vec::new();
        let mut raw = HashMap::new();
        for cfg in config.active_repos() {
            let cached = cache::load(&cfg.id, cfg.backend);
            let loaded = !cached.is_empty();
            let count = cached.len();
            if loaded {
                raw.insert(cfg.id.clone(), cached);
            }
            repos.push(RepoState {
                catalog_loaded: loaded,
                catalog_count: count,
                status_loaded: false,
                last_refresh: cache::stamp(&cfg.id),
                error: None,
                status_error: None,
                warning: None,
                cfg,
            });
        }

        let privilege = config.privilege;
        let search_placeholder = i18n.borrow().tr("Search apps…").to_owned();
        let title = i18n.borrow().tr("Store").to_owned();
        let menu = Menu::new(menu_entries(&i18n.borrow()));
        let runner = JobRunner::with_i18n(privilege, &i18n.borrow());
        let mut app = Self {
            i18n,
            config,
            repos,
            page: Page::Featured,
            plugin_category: None,
            nav: NavList::default(),
            nav_pages: Vec::new(),
            sidebar_visible: true,
            menu,
            menu_open: false,
            view_mode: ViewMode::Grid,
            search: Entry::new(search_placeholder)
                .leading(EntryIcon::Search)
                .clearable(true),
            search_active: false,
            select_mode: false,
            selection: HashSet::new(),
            scroll: ScrollArea::new(),
            packages: Vec::new(),
            view: Vec::new(),
            data_version: 0,
            dirty: true,
            view_signature: None,
            loading: HashMap::new(),
            working: None,
            selected: None,
            pending_open: None,
            confirm_remove: false,
            sheet: BottomSheet::new(),
            about: None,
            config_info: None,
            confirm_update_all: None,
            rollback: None,
            info: None,
            auth: None,
            last_auth: None,
            op_history: Vec::new(),
            notified_updates: cache::load_notified_updates(),
            daemon_state_mtime: updater::state_mtime(),
            daemon_check_at: Instant::now(),
            op_log: Vec::new(),
            log_read_at: Instant::now() - Duration::from_secs(10),
            last_sync: Instant::now(),
            op_started: None,
            background: false,
            toast: Toast::default(),
            toast_until: None,
            spinner: 0.0,
            pending: Pending::default(),
            hover_control: None,
            pointer: None,
            hover_card: None,
            hover_action: false,
            hover_refresh: false,
            hover_search: false,
            hover_select: false,
            hover_install_all: false,
            hover_clear_selection: false,
            hover_sidebar: false,
            hover_menu: false,
            hover_back: false,
            hover_forward: false,
            hover_view: false,
            hover_update_all: false,
            clipboard_text: None,
            paste_requested: false,
            title,
            started: false,
            history: vec![Page::Featured],
            history_pos: 0,
            raw,
            installed: HashMap::new(),
            updates: HashMap::new(),
            descriptions: HashMap::new(),
            index: HashMap::new(),
            runner,
        };
        // Najpierw wczytaj ostatni wynik daemona (jeśli jest) — katalogi z cache
        // i licznik aktualizacji będą gotowe, zanim odpowiedzą menedżery pakietów.
        app.seed_daemon_updates();
        let sources: Vec<String> = app.repos.iter().map(|repo| repo.cfg.id.clone()).collect();
        for source in sources {
            app.rebuild_source_packages(&source);
        }
        app.rebuild_nav();
        app.sync_view();
        app
    }

    /// Wczytuje aktualizacje z pliku stanu daemona bez odpytywania menedżerów.
    fn seed_daemon_updates(&mut self) {
        let Some(state) = updater::load_state() else {
            return;
        };
        self.apply_daemon_state(&state, false);
    }

    /// Nakłada wynik `luna-store-update` na stan Sklepu.
    ///
    /// Zwraca `true`, gdy coś się zmieniło. `rebuild` przebudowuje listy
    /// pakietów i nawigację (używane przy synchronizacji na żywo w `tick`).
    fn apply_daemon_state(&mut self, state: &updater::UpdateState, rebuild: bool) -> bool {
        let mut changed = false;
        for source in &state.sources {
            if source.error.is_some() {
                continue;
            }
            if !self.repos.iter().any(|repo| repo.cfg.id == source.id) {
                continue;
            }
            let map: HashMap<String, String> = source.updates.iter().cloned().collect();
            if self.updates.get(&source.id) == Some(&map) {
                continue;
            }
            self.updates.insert(source.id.clone(), map);
            changed = true;
            if rebuild {
                self.rebuild_source_packages(&source.id);
            }
        }
        if changed {
            self.data_version = self.data_version.wrapping_add(1);
            self.dirty = true;
            if rebuild {
                self.rebuild_nav();
            }
        }
        changed
    }

    /// Sprawdza, czy daemon zapisał nowszy stan aktualizacji (max co 5 s w `tick`).
    fn sync_daemon_state(&mut self) {
        let mtime = updater::state_mtime();
        if mtime == self.daemon_state_mtime {
            return;
        }
        self.daemon_state_mtime = mtime;
        let Some(state) = updater::load_state() else {
            return;
        };
        self.apply_daemon_state(&state, true);
    }

    /// Tłumaczy klucz w instancji i18n tej aplikacji.
    pub fn tr(&self, key: &str) -> String {
        self.i18n.borrow().tr(key).to_owned()
    }

    /// Tłumaczy klucz z podstawieniem `{argumentów}`.
    pub fn tr_args(&self, key: &str, args: &[(&str, &str)]) -> String {
        self.i18n.borrow().tr_args(key, args)
    }

    /// Instancja tłumaczeń należąca do aplikacji.
    pub fn i18n(&self) -> &Rc<RefCell<LunaI18n>> {
        &self.i18n
    }

    /// Kod języka wybranego w instancji aplikacji.
    pub fn language_code(&self) -> String {
        self.i18n.borrow().language_code().to_owned()
    }

    fn auth_prompt(&self, pending: PendingAuth, error: Option<String>) -> AuthPrompt {
        AuthPrompt::with_i18n(pending, error, &self.i18n.borrow())
    }

    /// Uruchamia pierwsze zapytania (cache jest już na ekranie).
    pub fn start_initial_jobs(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        let repos: Vec<RepoConfig> = self.repos.iter().map(|repo| repo.cfg.clone()).collect();
        for repo in repos {
            let cached_empty = self.raw.get(&repo.id).map(Vec::is_empty).unwrap_or(true);
            if cached_empty || cache::is_stale(&repo.id, self.config.refresh_minutes) {
                self.spawn_catalog(repo.clone());
            }
            self.spawn_status(repo);
        }
        self.last_sync = Instant::now();
    }

    pub fn refresh_all(&mut self) {
        if self.working.is_some() {
            self.show_toast(self.tr("Another operation is running"));
            return;
        }
        if self.repos.is_empty() {
            self.show_toast(self.tr("No package manager detected"));
            return;
        }
        let repos: Vec<RepoConfig> = self.repos.iter().map(|repo| repo.cfg.clone()).collect();
        for repo in repos {
            cache::invalidate(&repo.id);
            self.spawn_catalog(repo.clone());
            self.spawn_status(repo);
        }
        self.last_sync = Instant::now();
    }

    /// Pyta o potwierdzenie aktualizacji wszystkich pakietów.
    ///
    /// Samo potwierdzenie nie podnosi uprawnień — po „Aktualizuj wszystko”
    /// menedżer pakietów idzie przez `pkexec`, więc polkit pokaże okno hasła.
    pub fn update_all(&mut self) {
        if self.working.is_some() {
            self.show_toast(self.tr("Another operation is running"));
            return;
        }
        let count = self.update_count();
        if count == 0 {
            self.show_toast(self.tr("No updates"));
            return;
        }
        let body = self.tr_args(
            "{n} packages will be updated. Administrator authorization is required.",
            &[("n", &count.to_string())],
        );
        self.confirm_update_all = Some(
            AlertDialog::new(self.tr("Update all"), body)
                .width(560.0)
                .button(self.tr("Update all"))
                .button(self.tr("Cancel")),
        );
    }

    /// Odpowiedź na okno potwierdzenia „Aktualizuj wszystko”.
    pub fn answer_update_all(&mut self, confirmed: bool) {
        self.confirm_update_all = None;
        if confirmed {
            self.perform_update_all(None);
        }
    }

    fn perform_update_all(&mut self, password: Option<String>) {
        let repos: Vec<RepoConfig> = self
            .repos
            .iter()
            .filter(|repo| {
                self.updates
                    .get(&repo.cfg.id)
                    .is_some_and(|updates| !updates.is_empty())
            })
            .map(|repo| repo.cfg.clone())
            .collect();
        if repos.is_empty() {
            self.show_toast(self.tr("No updates"));
            return;
        }
        if self.config.privilege != Privilege::None
            && crate::admin::needs_password_prompt(self.config.privilege)
        {
            if password.is_none() {
                if !crate::admin::available(self.config.privilege) {
                    self.show_toast(self.tr("Administrator authorization is unavailable"));
                    return;
                }
                let prompt = self.auth_prompt(PendingAuth::UpdateAll, None);
                self.auth = Some(prompt);
                return;
            }
        } else if self.config.privilege != Privilege::None && password.is_none() {
            self.show_toast(self.tr("Authorization requested — check the system dialog"));
        }
        self.working = Some(self.tr("Updating all sources…"));
        self.op_started = Some(Instant::now());
        if password.is_some() {
            self.last_auth = Some(PendingAuth::UpdateAll);
        }
        self.close_details();
        self.search.set_focused(false);
        crate::oplog::append(&format!("== {} ==", self.tr("Updating all sources…")));
        self.runner
            .spawn_with_password(Job::UpdateAll(repos), password);
        // Aktualizacja masowa działa w tle — od razu pokazujemy jej status.
        self.go_to(Page::Status);
    }

    pub fn start_action(&mut self, package: &Package, kind: ActionKind) {
        if self.working.is_some() {
            self.show_toast(self.tr("Another operation is running"));
            return;
        }
        if !valid_package(&package.id) {
            self.show_toast(format!("{}: {}", self.tr("Failed"), package.id));
            return;
        }
        let Some(repo) = self
            .repos
            .iter()
            .find(|repo| repo.cfg.id == package.source)
            .map(|repo| repo.cfg.clone())
        else {
            self.show_toast(self.tr("Source is not available"));
            return;
        };
        if self.config.privilege != Privilege::None && needs_admin(&repo) {
            if crate::admin::needs_password_prompt(self.config.privilege) {
                if !crate::admin::available(self.config.privilege) {
                    self.show_toast(self.tr("Administrator authorization is unavailable"));
                    return;
                }
                self.close_details();
                let prompt = self.auth_prompt(
                    PendingAuth::Action {
                        package: Box::new(package.clone()),
                        kind,
                    },
                    None,
                );
                self.auth = Some(prompt);
                return;
            }
            self.show_toast(self.tr("Authorization requested — check the system dialog"));
        }
        self.spawn_action(package, kind, None);
    }

    /// Odpowiedź na okno hasła: uruchamia czekającą operację przez `sudo -S`.
    pub fn submit_auth(&mut self) {
        let Some(prompt) = self.auth.as_ref() else {
            return;
        };
        let password = prompt.password.text().to_owned();
        if password.is_empty() {
            let error = self.tr("Enter your password");
            if let Some(prompt) = self.auth.as_mut() {
                prompt.error = Some(error);
            }
            return;
        }
        let pending = prompt.pending.clone();
        self.auth = None;
        self.last_auth = Some(pending.clone());
        match pending {
            PendingAuth::Action { package, kind } => {
                self.spawn_action(&package, kind, Some(password))
            }
            PendingAuth::UpdateAll => self.perform_update_all(Some(password)),
            PendingAuth::InstallMany(packages) => {
                self.perform_install_many(packages, Some(password))
            }
            PendingAuth::Rollback { package, candidate } => {
                self.perform_rollback(*package, candidate, Some(password))
            }
        }
    }

    pub fn cancel_auth(&mut self) {
        self.auth = None;
        self.last_auth = None;
    }

    fn spawn_action(&mut self, package: &Package, kind: ActionKind, password: Option<String>) {
        let Some(repo) = self
            .repos
            .iter()
            .find(|repo| repo.cfg.id == package.source)
            .map(|repo| repo.cfg.clone())
        else {
            self.show_toast(self.tr("Source is not available"));
            return;
        };
        let label = match kind {
            ActionKind::Install => self.tr("Installing…"),
            ActionKind::Remove => self.tr("Removing…"),
            ActionKind::Update => self.tr("Updating…"),
            ActionKind::UpdateAll => self.tr("Updating all sources…"),
            ActionKind::Rollback => self.tr("Restoring…"),
        };
        self.op_started = Some(Instant::now());
        crate::oplog::append(&format!("== {label}: {} ==", package.name));
        self.working = Some(format!("{label} {}", package.name));
        self.close_details();
        self.search.set_focused(false);
        self.runner.spawn_with_password(
            Job::Action {
                repo,
                kind,
                id: package.id.clone(),
                name: package.name.clone(),
                remote: package
                    .remote
                    .clone()
                    .or_else(|| package_remote(&package.source, &self.repos)),
            },
            password,
        );
    }

    /// Klik w przycisk karty.
    pub fn card_action(&mut self, view_index: usize) {
        let Some(&index) = self.view.get(view_index) else {
            return;
        };
        let package = self.packages[index].clone();
        if package.has_update() {
            self.start_action(&package, ActionKind::Update);
        } else if !package.is_installed() {
            self.start_action(&package, ActionKind::Install);
        } else {
            let key = package.key();
            self.open_details(&key);
        }
    }

    /// Włącza/wyłącza tryb zaznaczania; wyjście czyści zaznaczenie.
    pub fn toggle_select_mode(&mut self) {
        self.select_mode = !self.select_mode;
        if !self.select_mode {
            self.selection.clear();
        }
    }

    /// Czy pakiet jest zaznaczony w trybie zbiorczym.
    pub fn is_selected(&self, package: &Package) -> bool {
        self.selection.contains(&package.key())
    }

    /// Zaznacza/odznacza kartę widoku (tryb zbiorczy).
    pub fn toggle_selection(&mut self, view_index: usize) {
        let Some(&index) = self.view.get(view_index) else {
            return;
        };
        let key = self.packages[index].key();
        if !self.selection.remove(&key) {
            self.selection.insert(key);
        }
    }

    /// Zaznacza wszystkie pakiety widoczne na bieżącej stronie.
    pub fn select_all_visible(&mut self) {
        for &index in &self.view {
            self.selection.insert(self.packages[index].key());
        }
    }

    /// Zaznaczone pakiety w kolejności nazw.
    pub fn selected_packages(&self) -> Vec<Package> {
        let mut packages: Vec<Package> = self
            .selection
            .iter()
            .filter_map(|key| {
                self.index
                    .get(key)
                    .map(|&index| self.packages[index].clone())
            })
            .collect();
        packages.sort_by(|a, b| a.sort_name.cmp(&b.sort_name));
        packages
    }

    /// Zaznaczone pakiety, które faktycznie coś zainstalują/zaktualizują.
    pub fn selection_actionable(&self) -> Vec<Package> {
        self.selected_packages()
            .into_iter()
            .filter(|package| !package.is_installed() || package.has_update())
            .collect()
    }

    /// Ile zaznaczonych pakietów ma coś do zrobienia (etykieta „Zainstaluj wszystkie”).
    pub fn actionable_count(&self) -> usize {
        self.selection_actionable().len()
    }

    /// „Zainstaluj wszystkie” — instaluje nowe pakiety i aktualizuje zaznaczone.
    ///
    /// Pakiety już zainstalowane bez aktualizacji są pomijane. Cała seria idzie
    /// jednym wątkiem (sekwencyjnie), więc menedżer nie blokuje własnej bazy.
    pub fn install_selected(&mut self) {
        if self.working.is_some() {
            self.show_toast(self.tr("Another operation is running"));
            return;
        }
        let packages = self.selection_actionable();
        if packages.is_empty() {
            self.show_toast(self.tr("Select packages to install"));
            return;
        }
        if self.config.privilege != Privilege::None {
            if crate::admin::needs_password_prompt(self.config.privilege) {
                if !crate::admin::available(self.config.privilege) {
                    self.show_toast(self.tr("Administrator authorization is unavailable"));
                    return;
                }
                self.close_details();
                let prompt = self.auth_prompt(PendingAuth::InstallMany(packages), None);
                self.auth = Some(prompt);
                return;
            }
            self.show_toast(self.tr("Authorization requested — check the system dialog"));
        }
        self.perform_install_many(packages, None);
    }

    fn perform_install_many(&mut self, packages: Vec<Package>, password: Option<String>) {
        let mut items = Vec::new();
        for package in &packages {
            let kind = if package.has_update() {
                ActionKind::Update
            } else if !package.is_installed() {
                ActionKind::Install
            } else {
                continue;
            };
            let Some(repo) = self
                .repos
                .iter()
                .find(|repo| repo.cfg.id == package.source)
                .map(|repo| repo.cfg.clone())
            else {
                continue;
            };
            items.push(BulkAction {
                repo,
                kind,
                id: package.id.clone(),
                name: package.name.clone(),
                remote: package
                    .remote
                    .clone()
                    .or_else(|| package_remote(&package.source, &self.repos)),
            });
        }
        if items.is_empty() {
            self.show_toast(self.tr("Select packages to install"));
            return;
        }
        let label = self.tr("Installing selected packages…");
        self.op_started = Some(Instant::now());
        self.working = Some(label.clone());
        self.last_auth = password
            .is_some()
            .then_some(PendingAuth::InstallMany(packages));
        self.close_details();
        self.search.set_focused(false);
        crate::oplog::append(&format!("== {label} =="));
        self.runner.spawn_with_password(Job::Bulk(items), password);
    }

    pub fn open_details(&mut self, key: &str) {
        let Some(index) = self.index.get(key).copied() else {
            return;
        };
        let package = &self.packages[index];
        let name = package.name.clone();
        let id = package.id.clone();
        let source = package.source.clone();
        let backend = package.backend;
        let needs_description = package.description.is_empty();
        self.selected = Some(key.to_owned());
        self.confirm_remove = false;
        self.menu_open = false;
        // Panel jest modalny — pole wyszukiwania nie może zostać aktywne pod nim.
        self.search.set_focused(false);
        self.sheet.set_title(Some(name));
        // Opis + metadane + przyciski potrzebują więcej miejsca niż domyślny panel.
        self.sheet.set_height(372.0);
        self.sheet.set_open_animated(true);
        if needs_description
            && matches!(
                backend,
                BackendKind::Pacman | BackendKind::Dnf | BackendKind::Emerge
            )
        {
            if let Some(repo) = self
                .repos
                .iter()
                .find(|repo| repo.cfg.id == source)
                .map(|repo| repo.cfg.clone())
            {
                self.spawn_describe(repo, id);
            }
        }
    }

    pub fn close_details(&mut self) {
        self.sheet.set_open_animated(false);
        self.confirm_remove = false;
    }

    /// Prosi o otwarcie pakietu po wczytaniu katalogów (`luna-store --package`).
    pub fn request_package(&mut self, query: impl Into<String>) {
        let query = query.into();
        if !query.trim().is_empty() {
            self.pending_open = Some(query);
        }
    }

    /// Próbuje otworzyć żądany pakiet — wołane co klatkę z pętli UI.
    ///
    /// Gdy katalogi jeszcze się wczytują, czekamy. Dopiero po zakończeniu
    /// ładowania brak dopasowania pokazujemy jako wyszukiwanie i komunikat.
    pub fn resolve_pending_open(&mut self) -> bool {
        let Some(query) = self.pending_open.clone() else {
            return false;
        };
        if let Some(index) = self.find_package(&query) {
            self.pending_open = None;
            self.page = Page::All;
            self.search.set_text(self.packages[index].id.clone());
            let key = self.packages[index].key();
            self.open_details(&key);
            self.dirty = true;
            return true;
        }
        if self.loading.is_empty() && !self.packages.is_empty() {
            self.pending_open = None;
            self.page = Page::All;
            self.search.set_text(query);
            self.search_active = true;
            self.dirty = true;
            self.show_toast(self.tr("Package not found"));
        }
        false
    }

    /// Dopasowuje nazwę z launchera (np. `org.gnome.Nautilus`) do pakietu.
    fn find_package(&self, query: &str) -> Option<usize> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return None;
        }
        let mut aliases = vec![query.clone()];
        if let Some(last) = query.rsplit('.').next() {
            if last != query {
                aliases.push(last.to_owned());
            }
        }
        let matches = |package: &Package, needle: &str| {
            package.id.to_lowercase() == needle || package.name.to_lowercase() == needle
        };
        // Najpierw zainstalowane (to one mają przycisk „Usuń”), potem cały katalog.
        for installed_only in [true, false] {
            for alias in &aliases {
                if let Some(index) = self.packages.iter().position(|package| {
                    (!installed_only || package.is_installed()) && matches(package, alias)
                }) {
                    return Some(index);
                }
            }
        }
        self.packages.iter().position(|package| {
            package.is_installed()
                && (package.id.to_lowercase().contains(&query)
                    || package.name.to_lowercase().contains(&query))
        })
    }

    pub fn selected_package(&self) -> Option<&Package> {
        self.selected
            .as_ref()
            .and_then(|key| self.index.get(key))
            .map(|index| &self.packages[*index])
    }

    /// Czy akcja dla wybranego pakietu wymaga hasła administratora.
    ///
    /// Pokazujemy to w panelu szczegółów, żeby użytkownik wiedział, że po
    /// „Zainstaluj” pojawi się okno autoryzacji polkit.
    pub fn action_requires_admin(&self) -> bool {
        let Some(package) = self.selected_package() else {
            return false;
        };
        self.config.privilege != Privilege::None
            && self
                .repos
                .iter()
                .find(|repo| repo.cfg.id == package.source)
                .map_or(true, |repo| needs_admin(&repo.cfg))
    }

    pub fn detail_primary(&mut self) {
        let Some(package) = self.selected_package().cloned() else {
            return;
        };
        if self.confirm_remove {
            self.start_action(&package, ActionKind::Remove);
        } else if package.has_update() {
            self.start_action(&package, ActionKind::Update);
        } else if package.is_installed() {
            self.confirm_remove = true;
        } else {
            self.start_action(&package, ActionKind::Install);
        }
    }

    pub fn detail_secondary(&mut self) {
        if self.confirm_remove {
            self.confirm_remove = false;
        } else if self
            .selected_package()
            .is_some_and(|package| package.is_installed() && package.has_update())
        {
            self.confirm_remove = true;
        }
    }

    /// Przygotowuje rollback zaznaczonego pakietu do najnowszej starszej wersji.
    pub fn rollback_selected(&mut self) {
        if self.working.is_some() {
            self.show_toast(self.tr("Another operation is running"));
            return;
        }
        let Some(package) = self.selected_package().cloned() else {
            self.show_toast(self.tr("Select a package"));
            return;
        };
        if !package.is_installed() {
            self.show_toast(self.tr("Only installed packages can be rolled back"));
            return;
        }
        let Some(repo) = self.repo_for(&package.source) else {
            self.show_toast(self.tr("Source is not available"));
            return;
        };
        let installed = package.installed_version.clone().unwrap_or_default();
        let candidates = match rollback::candidates(&repo, &package.id) {
            Ok(list) => list,
            Err(error) => {
                self.show_toast(format!("{}: {error}", self.tr("Rollback")));
                return;
            }
        };
        let candidate = candidates.into_iter().find(|candidate| {
            installed.is_empty()
                || compare_versions(&candidate.version, &installed) == Ordering::Less
        });
        let Some(candidate) = candidate else {
            self.show_toast(self.tr("No previous versions available"));
            return;
        };
        let body = self.tr_args(
            "{name} will be restored to version {version}.",
            &[("name", &package.name), ("version", &candidate.version)],
        );
        self.rollback = Some(RollbackPrompt {
            dialog: AlertDialog::new(self.tr("Restore previous version"), body)
                .width(560.0)
                .button(self.tr("Restore"))
                .button(self.tr("Cancel")),
            package,
            candidate,
        });
    }

    pub fn answer_rollback(&mut self, confirmed: bool) {
        let Some(prompt) = self.rollback.take() else {
            return;
        };
        if confirmed {
            self.perform_rollback(prompt.package, prompt.candidate, None);
        }
    }

    fn perform_rollback(
        &mut self,
        package: Package,
        candidate: Candidate,
        password: Option<String>,
    ) {
        let Some(repo) = self.repo_for(&package.source) else {
            self.show_toast(self.tr("Source is not available"));
            return;
        };
        let operation = match rollback::operation(&repo, &package.id, &candidate) {
            Ok(operation) => operation,
            Err(error) => {
                self.show_toast(format!("{}: {error}", self.tr("Rollback")));
                return;
            }
        };
        if operation.privileged
            && self.config.privilege != Privilege::None
            && crate::admin::needs_password_prompt(self.config.privilege)
            && password.is_none()
        {
            if !crate::admin::available(self.config.privilege) {
                self.show_toast(self.tr("Administrator authorization is unavailable"));
                return;
            }
            let prompt = self.auth_prompt(
                PendingAuth::Rollback {
                    package: Box::new(package),
                    candidate,
                },
                None,
            );
            self.auth = Some(prompt);
            return;
        }
        let label = format!("{} {}", self.tr("Restoring…"), package.name);
        self.op_started = Some(Instant::now());
        self.working = Some(label.clone());
        self.last_auth = password.is_some().then(|| PendingAuth::Rollback {
            package: Box::new(package.clone()),
            candidate: candidate.clone(),
        });
        self.close_details();
        self.search.set_focused(false);
        crate::oplog::append(&format!("== {label} =="));
        self.runner.spawn_with_password(
            Job::Rollback {
                repo,
                id: package.id,
                name: package.name,
                operation,
            },
            password,
        );
    }

    /// Pokazuje uprawnienia zainstalowanej aplikacji Flatpak.
    pub fn show_flatpak_permissions(&mut self) {
        let Some(package) = self.selected_package().cloned() else {
            self.show_toast(self.tr("Select a package"));
            return;
        };
        if package.backend != BackendKind::Flatpak {
            self.show_toast(self.tr("Permissions are available for Flatpak apps"));
            return;
        }
        let Some(repo) = self.repo_for(&package.source) else {
            self.show_toast(self.tr("Source is not available"));
            return;
        };
        match rollback::flatpak_permissions(&repo, &package.id) {
            Ok(text) => {
                let body = if text.trim().is_empty() {
                    self.tr("No permissions declared.")
                } else {
                    text
                };
                self.info = Some(
                    AlertDialog::new(self.tr("Flatpak permissions"), body)
                        .width(600.0)
                        .button(self.tr("Done")),
                );
            }
            Err(error) => self.show_toast(format!("{}: {error}", self.tr("Failed"))),
        }
    }

    fn repo_for(&self, source: &str) -> Option<RepoConfig> {
        self.repos
            .iter()
            .find(|repo| repo.cfg.id == source)
            .map(|repo| repo.cfg.clone())
    }

    pub fn go_to(&mut self, page: Page) {
        self.navigate(page, true);
    }

    fn navigate(&mut self, page: Page, record: bool) {
        if self.page == page {
            return;
        }
        if record {
            self.history.truncate(self.history_pos + 1);
            self.history.push(page.clone());
            if self.history.len() > 64 {
                let drop = self.history.len() - 64;
                self.history.drain(0..drop);
            }
            self.history_pos = self.history.len() - 1;
        }
        self.page = page;
        // Nowa strona czyści wyszukiwanie — pole nie zostaje z nieaktualnym filtrem.
        self.search.clear();
        self.search.set_focused(false);
        self.scroll = ScrollArea::new();
        self.dirty = true;
        self.select_nav();
        self.sync_view();
    }

    pub fn can_go_back(&self) -> bool {
        self.history_pos > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.history_pos + 1 < self.history.len()
    }

    pub fn go_back(&mut self) {
        if !self.can_go_back() {
            return;
        }
        self.history_pos -= 1;
        let page = self.history[self.history_pos].clone();
        self.navigate(page, false);
    }

    pub fn go_forward(&mut self) {
        if !self.can_go_forward() {
            return;
        }
        self.history_pos += 1;
        let page = self.history[self.history_pos].clone();
        self.navigate(page, false);
    }

    /// Przełącza siatkę i listę (ikona w headerbarze).
    pub fn toggle_view_mode(&mut self) {
        self.view_mode = match self.view_mode {
            ViewMode::Grid => ViewMode::List,
            ViewMode::List => ViewMode::Grid,
        };
        self.scroll = ScrollArea::new();
    }

    pub fn on_query_changed(&mut self) {
        self.scroll = ScrollArea::new();
        self.dirty = true;
        // Bez tego nowy filtr byłby widoczny dopiero po następnym wyniku
        // z wątku — a przy samym wpisywaniu żaden wynik nie nadchodzi.
        self.sync_view();
    }

    pub fn sync_view(&mut self) {
        // Zaznaczenie może wskazywać na pakiety, których już nie ma po zmianie
        // źródła — usuwamy martwe klucze, żeby „Zainstaluj wszystkie” ich nie goniło.
        if !self.selection.is_empty() {
            let index = &self.index;
            self.selection.retain(|key| index.contains_key(key));
        }
        let query = self.search.text().trim().to_lowercase();
        let signature = ViewSignature {
            version: self.data_version,
            page: self.page.clone(),
            query: query.clone(),
        };
        if !self.dirty && self.view_signature.as_ref() == Some(&signature) {
            return;
        }

        let mut view: Vec<usize> = match &self.page {
            Page::Featured => self.featured_view(),
            Page::All => (0..self.packages.len()).collect(),
            Page::Installed => self
                .packages
                .iter()
                .enumerate()
                .filter(|(_, package)| package.is_installed())
                .map(|(index, _)| index)
                .collect(),
            Page::Updates => self
                .packages
                .iter()
                .enumerate()
                .filter(|(_, package)| package.has_update())
                .map(|(index, _)| index)
                .collect(),
            Page::Plugins => {
                let wanted = self.plugin_category.as_deref();
                self.packages
                    .iter()
                    .enumerate()
                    .filter(|(_, package)| {
                        self.is_plugin_source(&package.source)
                            && wanted.is_none_or(|wanted| {
                                package
                                    .category
                                    .as_deref()
                                    .is_some_and(|category| category.eq_ignore_ascii_case(wanted))
                            })
                    })
                    .map(|(index, _)| index)
                    .collect()
            }
            Page::Status => Vec::new(),
            Page::Source(source) => self
                .packages
                .iter()
                .enumerate()
                .filter(|(_, package)| &package.source == source)
                .map(|(index, _)| index)
                .collect(),
        };

        if !query.is_empty() {
            // Wyszukiwanie jest globalne: szukamy we **wszystkich** źródłach, nie
            // tylko na bieżącej stronie (inaczej np. „Odkrywaj” nie znajduje
            // niczego poza polecanymi aplikacjami).
            view = (0..self.packages.len())
                .filter(|index| self.packages[*index].search.contains(&query))
                .collect();
            view.sort_by(|a, b| {
                let left = &self.packages[*a];
                let right = &self.packages[*b];
                search_rank(left, &query)
                    .cmp(&search_rank(right, &query))
                    .then_with(|| left.sort_name.cmp(&right.sort_name))
                    .then_with(|| left.id.cmp(&right.id))
            });
        } else if self.page != Page::Featured {
            view.sort_by(|a, b| {
                self.packages[*a]
                    .sort_name
                    .cmp(&self.packages[*b].sort_name)
                    .then_with(|| self.packages[*a].id.cmp(&self.packages[*b].id))
            });
        }

        self.view = view;
        self.view_signature = Some(signature);
        self.dirty = false;
    }

    /// Czy źródło obsługuje wtyczki Lua (`luna-plugin`)?
    pub fn is_plugin_source(&self, source: &str) -> bool {
        self.repos
            .iter()
            .any(|repo| repo.cfg.id == source && repo.cfg.is_plugins())
    }

    /// Kategorie wtyczek obecne w katalogu (w kolejności `Widgets`, `System`, …).
    pub fn plugin_categories(&self) -> Vec<String> {
        const ORDER: [&str; 6] = [
            "Widgets",
            "System",
            "Media",
            "Productivity",
            "Development",
            "Other",
        ];
        let mut found: Vec<String> = self
            .packages
            .iter()
            .filter(|package| self.is_plugin_source(&package.source))
            .filter_map(|package| package.category.clone())
            .filter(|category| !category.is_empty())
            .collect();
        found.sort_by(|a, b| {
            let rank = |value: &str| {
                ORDER
                    .iter()
                    .position(|known| known.eq_ignore_ascii_case(value))
                    .unwrap_or(ORDER.len())
            };
            rank(a)
                .cmp(&rank(b))
                .then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
        });
        found.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        found
    }

    /// Ustawia filtr kategorii na stronie „Plugins” (`None` = wszystkie).
    pub fn set_plugin_category(&mut self, category: Option<String>) {
        if self.plugin_category == category {
            return;
        }
        self.plugin_category = category;
        self.dirty = true;
        self.scroll = ScrollArea::new();
        self.sync_view();
    }

    fn featured_view(&self) -> Vec<usize> {
        let featured = self.config.featured.clone();
        let mut scored: Vec<(usize, u8, usize)> = Vec::new();
        if !featured.is_empty() {
            for (index, package) in self.packages.iter().enumerate() {
                if let Some((position, rank)) = package.featured_score(&featured) {
                    scored.push((position, rank, index));
                }
            }
            scored.sort_by(|(position_a, rank_a, a), (position_b, rank_b, b)| {
                position_a
                    .cmp(position_b)
                    .then(rank_a.cmp(rank_b))
                    .then_with(|| {
                        self.packages[*a]
                            .sort_name
                            .cmp(&self.packages[*b].sort_name)
                    })
            });
        }
        let mut seen = HashSet::new();
        let mut view: Vec<usize> = scored
            .into_iter()
            .map(|(_, _, index)| index)
            .filter(|index| seen.insert(self.packages[*index].key()))
            .collect();
        view.truncate(120);

        if view.is_empty() {
            // Brak dopasowań do listy `featured` — pokaż pakiet z opisem,
            // żeby pierwszy ekran nie był pusty na małych repozytoriach.
            let mut fallback: Vec<usize> = self
                .packages
                .iter()
                .enumerate()
                .filter(|(_, package)| !package.description.is_empty())
                .map(|(index, _)| index)
                .collect();
            fallback.sort_by(|a, b| {
                self.packages[*a]
                    .sort_name
                    .cmp(&self.packages[*b].sort_name)
                    .then_with(|| self.packages[*a].id.cmp(&self.packages[*b].id))
            });
            fallback.truncate(60);
            view = fallback;
        }
        view
    }

    pub fn poll_jobs(&mut self) {
        let results = self.runner.poll();
        if results.is_empty() {
            return;
        }
        for result in results {
            match result {
                JobResult::Catalog {
                    source,
                    packages,
                    error,
                } => {
                    self.end_load(&source);
                    if let Some(error) = &error {
                        if let Some(repo) = self.repo_mut(&source) {
                            repo.error = Some(error.clone());
                        }
                    }
                    if !packages.is_empty() {
                        if let Some(backend) = self
                            .repos
                            .iter()
                            .find(|repo| repo.cfg.id == source)
                            .map(|repo| repo.cfg.backend)
                        {
                            cache::save(&source, backend, &packages);
                        }
                        let count = packages.len();
                        self.raw.insert(source.clone(), packages);
                        if let Some(repo) = self.repo_mut(&source) {
                            repo.catalog_loaded = true;
                            repo.catalog_count = count;
                            repo.last_refresh = Some(SystemTime::now());
                            if error.is_none() {
                                repo.error = None;
                            }
                        }
                        self.rebuild_source_packages(&source);
                        self.data_version = self.data_version.wrapping_add(1);
                        self.dirty = true;
                        self.rebuild_nav();
                    }
                }
                JobResult::Status {
                    source,
                    installed,
                    updates,
                    error,
                    warning,
                } => {
                    self.end_load(&source);
                    if let Some(error) = error {
                        if let Some(repo) = self.repo_mut(&source) {
                            repo.status_error = Some(error);
                        }
                    } else if let (Some(installed), Some(updates)) = (installed, updates) {
                        self.installed.insert(
                            source.clone(),
                            installed.into_iter().collect::<HashMap<_, _>>(),
                        );
                        self.updates.insert(
                            source.clone(),
                            updates.into_iter().collect::<HashMap<_, _>>(),
                        );
                        if let Some(repo) = self.repo_mut(&source) {
                            repo.status_loaded = true;
                            repo.status_error = None;
                            repo.warning = warning;
                        }
                        self.rebuild_source_packages(&source);
                        self.data_version = self.data_version.wrapping_add(1);
                        self.dirty = true;
                        self.rebuild_nav();
                    }
                }
                JobResult::Described {
                    source,
                    id,
                    description,
                } => {
                    self.end_load(&source);
                    if !description.is_empty() {
                        let key = package_key(&source, &id);
                        self.descriptions.insert(key.clone(), description.clone());
                        if let Some(index) = self.index.get(&key).copied() {
                            self.packages[index].description = description;
                            self.packages[index].refresh_search();
                            self.data_version = self.data_version.wrapping_add(1);
                            self.dirty = true;
                        }
                    }
                }
                JobResult::ActionDone(outcome) => {
                    self.working = None;
                    self.op_started = None;
                    if outcome.success {
                        let message = match outcome.kind {
                            ActionKind::Install => {
                                format!("{}: {}", self.tr("Installed"), outcome.name)
                            }
                            ActionKind::Remove => {
                                format!("{}: {}", self.tr("Removed"), outcome.name)
                            }
                            ActionKind::Update => {
                                format!("{}: {}", self.tr("Updated"), outcome.name)
                            }
                            ActionKind::UpdateAll => self.tr("All updates installed"),
                            ActionKind::Rollback => {
                                format!("{}: {}", self.tr("Restored"), outcome.name)
                            }
                        };
                        self.show_toast(message);
                        // Powiadomienie systemowe — użytkownik może kliknąć i wrócić
                        // do Sklepu (powłoka aktywuje istniejące okno).
                        match outcome.kind {
                            ActionKind::Install => {
                                crate::notify::installed(&self.i18n.borrow(), &outcome.name)
                            }
                            ActionKind::Remove => {
                                crate::notify::removed(&self.i18n.borrow(), &outcome.name)
                            }
                            ActionKind::Update => {
                                crate::notify::updated(&self.i18n.borrow(), &outcome.name)
                            }
                            ActionKind::UpdateAll => {
                                crate::notify::updates_installed(&self.i18n.borrow(), &outcome.name)
                            }
                            ActionKind::Rollback => {
                                crate::notify::updated(&self.i18n.borrow(), &outcome.name)
                            }
                        }
                        if outcome.kind == ActionKind::UpdateAll {
                            self.refresh_statuses();
                        } else if let Some(source) = outcome.source.clone() {
                            self.refresh_status(&source);
                        }
                        self.close_details();
                        self.last_auth = None;
                    } else {
                        let detail = outcome.detail.clone().unwrap_or_default();
                        let lower = detail.to_lowercase();
                        let auth_error = lower.contains("sorry, try again")
                            || lower.contains("incorrect password")
                            || lower.contains("authentication failure");
                        let dismissed = lower.contains("dismissed")
                            || lower.contains("cancelled")
                            || lower.contains("canceled");
                        if auth_error && self.last_auth.is_some() {
                            // Złe hasło: wracamy do formularza zamiast zamykać go z błędem.
                            let error = self.tr("Incorrect password. Try again.");
                            let prompt =
                                self.auth_prompt(self.last_auth.clone().unwrap(), Some(error));
                            self.auth = Some(prompt);
                        } else if dismissed {
                            // Użytkownik zamknął okno polkit — to nie jest błąd,
                            // który powinien wisieć jako trwałe powiadomienie.
                            self.show_toast(self.tr("Cancelled"));
                        } else {
                            let first = detail.lines().next().unwrap_or("").trim().to_owned();
                            self.show_toast(format!("{}: {}", self.tr("Failed"), first));
                            crate::notify::failed(
                                &self.i18n.borrow(),
                                if first.is_empty() { &detail } else { &first },
                            );
                        }
                    }
                    self.op_history.push(OpRecord {
                        kind: outcome.kind,
                        name: outcome.name,
                        success: outcome.success,
                        detail: outcome.detail,
                        finished: SystemTime::now(),
                    });
                    if self.op_history.len() > 50 {
                        self.op_history.remove(0);
                    }
                    self.op_log = crate::oplog::tail(200);
                }
                JobResult::BulkDone(outcomes) => {
                    self.working = None;
                    self.op_started = None;
                    let mut successes: Vec<String> = Vec::new();
                    let mut all_updates = true;
                    let mut first_failure: Option<String> = None;
                    let mut auth_error = false;
                    let mut sources: HashSet<String> = HashSet::new();
                    for outcome in outcomes {
                        if let Some(source) = &outcome.source {
                            sources.insert(source.clone());
                        }
                        if outcome.success {
                            successes.push(outcome.name.clone());
                            if outcome.kind != ActionKind::Update {
                                all_updates = false;
                            }
                        } else if first_failure.is_none() {
                            let detail = outcome.detail.clone().unwrap_or_default();
                            let lower = detail.to_lowercase();
                            auth_error = lower.contains("sorry, try again")
                                || lower.contains("incorrect password")
                                || lower.contains("authentication failure");
                            first_failure = Some(detail);
                        }
                        self.op_history.push(OpRecord {
                            kind: outcome.kind,
                            name: outcome.name.clone(),
                            success: outcome.success,
                            detail: outcome.detail.clone(),
                            finished: SystemTime::now(),
                        });
                    }
                    while self.op_history.len() > 50 {
                        self.op_history.remove(0);
                    }
                    if let Some(detail) = first_failure {
                        if auth_error && self.last_auth.is_some() {
                            // Cała seria czeka na poprawne hasło.
                            let error = self.tr("Incorrect password. Try again.");
                            let prompt =
                                self.auth_prompt(self.last_auth.clone().unwrap(), Some(error));
                            self.auth = Some(prompt);
                        } else {
                            let first = detail.lines().next().unwrap_or("").trim().to_owned();
                            self.show_toast(format!("{}: {}", self.tr("Failed"), first));
                            crate::notify::failed(
                                &self.i18n.borrow(),
                                if first.is_empty() { &detail } else { &first },
                            );
                        }
                    } else {
                        let names = successes.join(", ");
                        let summary = if all_updates {
                            self.tr("Updated")
                        } else {
                            self.tr("Installed")
                        };
                        self.show_toast(format!("{summary}: {names}"));
                        if all_updates {
                            crate::notify::updated(&self.i18n.borrow(), &names);
                        } else {
                            crate::notify::installed(&self.i18n.borrow(), &names);
                        }
                        // Po udanej serii odblokowujemy listę i wychodzimy z trybu
                        // zaznaczania — można od razu wybrać kolejne pakiety.
                        self.last_auth = None;
                        self.selection.clear();
                        self.select_mode = false;
                    }
                    for source in sources {
                        self.refresh_status(&source);
                    }
                    self.op_log = crate::oplog::tail(200);
                }
            }
        }
        // Powiadamiaj tylko przy wzroście liczby aktualizacji — bez powtarzania
        // tego samego komunikatu przy każdym odświeżeniu. Licznik jest wspólny
        // z daemonem `luna-store-update` (plik `notified-updates`).
        let updates = self.update_count();
        let stored = cache::load_notified_updates();
        let previous = stored.max(self.notified_updates);
        if updates > previous {
            crate::notify::updates_available(&self.i18n.borrow(), updates);
        }
        // W trakcie wczytywania części źródeł nie obniżaj licznika — inaczej
        // chwilowy stan „0” wywołałby ponowne powiadomienie po dojściu reszty.
        if updates != stored && (updates > stored || self.loading.is_empty()) {
            cache::save_notified_updates(updates);
        }
        self.notified_updates = updates;
        self.sync_view();
    }

    pub fn tick(&mut self, dt: f64) {
        self.spinner = (self.spinner + dt * 0.75).rem_euclid(1.0);
        // Bez tego panel szczegółów i powiadomienia zostają na progress = 0,
        // czyli są „otwarte”, ale niewidoczne (i blokują wejście jak modal).
        self.sheet.advance(dt, 0.22);
        self.toast.advance(dt, 0.28);
        // Proces uruchomiony wcześniej (np. pkexec po zamknięciu okna) jest
        // wykrywany po pliku PID — strona Status pokazuje go jako „w tle”.
        let background = crate::oplog::running_pid().is_some();
        if background != self.background {
            self.background = background;
            self.log_read_at = Instant::now() - Duration::from_secs(10);
            if !background {
                // Zakończyła się operacja, której nie śledził ten proces UI.
                self.refresh_statuses();
            }
        }
        // Strona „Status” i trwająca operacja czytają ogon dziennika (max 2 Hz).
        if (self.page == Page::Status || self.working.is_some() || self.background)
            && self.log_read_at.elapsed() >= Duration::from_millis(500)
        {
            self.op_log = crate::oplog::tail(200);
            self.log_read_at = Instant::now();
        }
        if let Some(until) = self.toast_until {
            if Instant::now() >= until {
                self.toast.set_open_animated(false);
                self.toast_until = None;
            }
        }
        if self.daemon_check_at.elapsed() >= Duration::from_secs(5) {
            self.daemon_check_at = Instant::now();
            self.sync_daemon_state();
        }
        if self.auto_sync_due() {
            self.auto_sync();
        }
    }

    pub fn needs_frames(&self) -> bool {
        !self.loading.is_empty()
            || self.working.is_some()
            || self.background
            || crate::oplog::running_pid().is_some()
            || self.sheet.is_animating()
            || self.toast.is_animating()
            || self.toast_until.is_some()
    }

    pub fn apply_pending(&mut self, frame: &mut Frame) {
        if self.pending.close {
            self.pending.close = false;
            frame.close();
        }
        if self.pending.minimize {
            self.pending.minimize = false;
            frame.minimize();
        }
        if self.pending.maximize {
            self.pending.maximize = false;
            frame.toggle_maximize();
        }
        if self.pending.begin_move {
            self.pending.begin_move = false;
            frame.begin_move();
        }
    }

    pub fn status_page(&self) -> Option<StatusPage> {
        // „Status” ma własny widok (dziennik + historia operacji).
        if self.page == Page::Status {
            return None;
        }
        if self.repos.is_empty() {
            return Some(
                StatusPage::new(self.tr("No package manager detected"))
                    .icon(StatusIcon::Folder)
                    .description(
                        self.tr("Install pacman, pag, apt, dnf, emerge or Flatpak, then refresh."),
                    )
                    .action(self.tr("Refresh")),
            );
        }
        if !self.view.is_empty() {
            return None;
        }
        if !self.loading.is_empty() || self.working.is_some() {
            return Some(
                StatusPage::new(self.tr("Loading…"))
                    .icon(StatusIcon::Search)
                    .description(self.tr("Loading packages from your repositories")),
            );
        }
        if !self.search.text().trim().is_empty() {
            return Some(
                StatusPage::new(self.tr("No apps match the filter"))
                    .icon(StatusIcon::Search)
                    .description(self.tr("Try another phrase or clear the search."))
                    .action(self.tr("Clear search")),
            );
        }
        match self.page {
            Page::Updates => Some(
                StatusPage::new(self.tr("Everything is up to date"))
                    .icon(StatusIcon::File)
                    .description(self.tr("No updates are available right now.")),
            ),
            Page::Installed => Some(
                StatusPage::new(self.tr("No installed packages"))
                    .icon(StatusIcon::Folder)
                    .description(self.tr("Install something from the All apps page."))
                    .action(self.tr("Show all apps")),
            ),
            Page::Featured => Some(
                StatusPage::new(self.tr("No featured apps"))
                    .icon(StatusIcon::Folder)
                    .description(self.tr("Your sources did not return any applications."))
                    .action(self.tr("Show all apps")),
            ),
            _ => Some(
                StatusPage::new(self.tr("No packages"))
                    .icon(StatusIcon::Folder)
                    .description(self.tr("Refresh the sources or check your connection."))
                    .action(self.tr("Refresh")),
            ),
        }
    }

    /// Obsługa pozycji menu ☰ (indeksy zgodne z [`menu_entries`]).
    pub fn menu_action(&mut self, index: usize) {
        match index {
            0 => self.refresh_all(),
            2 => self.go_to(Page::Featured),
            3 => self.go_to(Page::All),
            4 => self.go_to(Page::Installed),
            5 => self.go_to(Page::Updates),
            6 => self.toggle_select_mode(),
            7 => self.go_to(Page::Status),
            9 => self.rollback_selected(),
            10 => self.show_flatpak_permissions(),
            12 => self.open_configuration(),
            13 => self.show_about(),
            _ => {}
        }
    }

    /// Okno „O aplikacji” z wersją, licencją i listą źródeł.
    pub fn show_about(&mut self) {
        let mut body = format!(
            "Luna Store {}\n{}\n\n© 2026 Luna Project · GPL-3.0-or-later",
            env!("CARGO_PKG_VERSION"),
            self.tr("Install and update software.")
        );
        if let Some(path) = &self.config.path {
            body.push_str(&format!(
                "\n\n{}: {}",
                self.tr("Configuration"),
                path.display()
            ));
        }
        if !self.repos.is_empty() {
            let names = self
                .repos
                .iter()
                .map(|repo| repo.cfg.name.clone())
                .collect::<Vec<_>>()
                .join(", ");
            body.push_str(&format!("\n{}: {names}", self.tr("Sources")));
        }
        self.about = Some(
            AlertDialog::new(self.tr("About"), body)
                .width(560.0)
                .button(self.tr("Done")),
        );
    }

    /// Okno „Konfiguracja repozytorium” — ścieżka, źródła i otwarcie pliku.
    pub fn open_configuration(&mut self) {
        let Some(path) = self.config.path.clone() else {
            self.show_toast(self.tr("No configuration file"));
            return;
        };
        let mut lines = vec![path.display().to_string(), String::new()];
        if let Some(warning) = &self.config.warning {
            lines.push(format!("{}: {warning}", self.tr("Configuration error")));
            lines.push(String::new());
        }
        if self.repos.is_empty() {
            lines.push(self.tr("No package manager detected"));
        } else {
            for repo in &self.repos {
                lines.push(format!(
                    "{} · {} · {}",
                    repo.cfg.name,
                    repo.cfg.backend,
                    if repo.cfg.is_active() {
                        self.tr("Enabled")
                    } else {
                        self.tr("Disabled")
                    }
                ));
            }
        }
        self.config_info = Some(
            AlertDialog::new(self.tr("Repository configuration"), lines.join("\n"))
                .width(620.0)
                .button(self.tr("Open file"))
                .button(self.tr("Done")),
        );
    }

    /// Otwiera plik konfiguracji w domyślnym edytorze (`xdg-open`).
    pub fn open_config_file(&mut self) {
        let Some(path) = self.config.path.clone() else {
            self.show_toast(self.tr("No configuration file"));
            return;
        };
        match std::process::Command::new("xdg-open").arg(&path).spawn() {
            Ok(_) => self.show_toast(format!("{}: {}", self.tr("Opened"), path.display())),
            Err(_) => self.show_toast(self.tr("Could not open configuration")),
        }
    }

    pub fn status_action(&mut self) {
        if self.repos.is_empty() {
            self.refresh_all();
            return;
        }
        if !self.search.text().trim().is_empty() {
            self.search.clear();
            self.on_query_changed();
            return;
        }
        if matches!(self.page, Page::Installed | Page::Featured) {
            self.go_to(Page::All);
        } else {
            self.refresh_all();
        }
    }

    /// Wstrzykuje dane źródła bez uruchamiania wątków (podgląd/headless, testy).
    #[doc(hidden)]
    pub fn preview_data(
        &mut self,
        source: &str,
        packages: Vec<RawPackage>,
        installed: Vec<(String, String)>,
        updates: Vec<(String, String)>,
    ) {
        self.raw.insert(source.to_owned(), packages);
        self.installed
            .insert(source.to_owned(), installed.into_iter().collect());
        self.updates
            .insert(source.to_owned(), updates.into_iter().collect());
        self.rebuild_source_packages(source);
        self.data_version = self.data_version.wrapping_add(1);
        self.dirty = true;
        self.rebuild_nav();
        self.sync_view();
    }

    pub fn is_loading(&self) -> bool {
        !self.loading.is_empty()
    }

    pub fn update_count(&self) -> usize {
        self.packages
            .iter()
            .filter(|package| package.has_update())
            .count()
    }

    pub fn repo_name<'a>(&'a self, source: &str) -> &'a str {
        self.repos
            .iter()
            .find(|repo| repo.cfg.id == source)
            .map(|repo| repo.cfg.name.as_str())
            .unwrap_or("")
    }

    pub fn error_text(&self) -> Option<&str> {
        self.repos.iter().find_map(|repo| {
            repo.error
                .as_deref()
                .or(repo.status_error.as_deref())
                .or(repo.warning.as_deref())
        })
    }

    pub fn show_toast(&mut self, message: String) {
        let message = truncate(&message, 160);
        self.toast = Toast::new(message);
        self.toast.show_animated();
        self.toast_until = Some(Instant::now() + Duration::from_secs(4));
    }

    pub(crate) fn rebuild_nav(&mut self) {
        let updates = self.update_count();
        let mut entries = Vec::new();
        let mut icons = Vec::new();
        let mut pages = Vec::new();

        entries.push(NavEntry::Section(self.tr("Store")));
        icons.push(None);
        pages.push(None);

        let updates_label = if updates > 0 {
            format!("{} ({updates})", self.tr("Updates"))
        } else {
            self.tr("Updates")
        };
        for (label, icon, page) in [
            (self.tr("Featured"), IconName::Star, Page::Featured),
            (self.tr("All apps"), IconName::Store, Page::All),
            (self.tr("Plugins"), IconName::Archive, Page::Plugins),
            (self.tr("Installed"), IconName::Check, Page::Installed),
            (updates_label, IconName::Clock, Page::Updates),
            (self.tr("Status"), IconName::Info, Page::Status),
        ] {
            entries.push(NavEntry::Item(label));
            icons.push(Some(icon));
            pages.push(Some(page));
        }

        if self.repos.iter().any(|repo| !repo.cfg.is_plugins()) {
            entries.push(NavEntry::Section(self.tr("Sources")));
            icons.push(None);
            pages.push(None);
            for repo in &self.repos {
                // Źródło wtyczek ma własną stronę „Plugins” z kategoriami.
                if repo.cfg.is_plugins() {
                    continue;
                }
                entries.push(NavEntry::Item(repo.cfg.name.clone()));
                icons.push(Some(source_icon(repo.cfg.backend)));
                pages.push(Some(Page::Source(repo.cfg.id.clone())));
            }
        }

        self.nav = NavList::new(entries).monochrome(true);
        self.nav.set_icons(icons);
        self.nav_pages = pages;
        self.select_nav();
    }

    fn select_nav(&mut self) {
        if let Some(index) = self
            .nav_pages
            .iter()
            .position(|page| page.as_ref() == Some(&self.page))
        {
            self.nav.set_selected(Some(index));
            return;
        }
        if self.page != Page::All {
            self.page = Page::All;
            self.dirty = true;
            if let Some(index) = self
                .nav_pages
                .iter()
                .position(|page| page.as_ref() == Some(&Page::All))
            {
                self.nav.set_selected(Some(index));
            }
        }
    }

    pub(crate) fn rebuild_source_packages(&mut self, source: &str) {
        let Some((backend, remote_default)) = self
            .repos
            .iter()
            .find(|repo| repo.cfg.id == source)
            .map(|repo| (repo.cfg.backend, repo.cfg.remote.clone()))
        else {
            return;
        };
        // Celowo nie klonujemy katalogu: przy 100 000 pakietów kopia przy
        // każdym odświeżeniu stanu instalacji byłaby zauważalna.
        self.packages.retain(|package| package.source != source);
        let mut present = HashSet::new();
        {
            let raw = self.raw.get(source);
            let installed = self.installed.get(source);
            let updates = self.updates.get(source);

            if let Some(raw) = raw {
                for item in raw {
                    let key = package_key(source, &item.id);
                    let description = self
                        .descriptions
                        .get(&key)
                        .filter(|description| !description.is_empty())
                        .cloned()
                        .unwrap_or_else(|| item.description.clone());
                    present.insert(item.id.clone());
                    let package = Package::new(
                        source.to_owned(),
                        backend,
                        item.remote.clone().or_else(|| remote_default.clone()),
                        item.id.clone(),
                        item.name.clone(),
                        item.version.clone(),
                        description,
                        installed.and_then(|map| map.get(&item.id).cloned()),
                        updates.and_then(|map| map.get(&item.id).cloned()),
                    )
                    .with_category(item.category.clone())
                    .with_metadata(
                        item.author.clone(),
                        item.license.clone(),
                        item.homepage.clone(),
                        item.image.clone(),
                    );
                    self.packages.push(package);
                }
            }

            if let Some(installed) = installed {
                for (id, version) in installed {
                    if present.contains(id) {
                        continue;
                    }
                    let key = package_key(source, id);
                    let description = self.descriptions.get(&key).cloned().unwrap_or_default();
                    self.packages.push(Package::new(
                        source.to_owned(),
                        backend,
                        remote_default.clone(),
                        id.clone(),
                        id.clone(),
                        version.clone(),
                        description,
                        Some(version.clone()),
                        updates.and_then(|map| map.get(id).cloned()),
                    ));
                }
            }
        }

        self.rebuild_index();
        self.dirty = true;
    }

    fn rebuild_index(&mut self) {
        self.index.clear();
        for (index, package) in self.packages.iter().enumerate() {
            self.index.insert(package.key(), index);
        }
    }

    fn repo_mut(&mut self, id: &str) -> Option<&mut RepoState> {
        self.repos.iter_mut().find(|repo| repo.cfg.id == id)
    }

    fn spawn_catalog(&mut self, repo: RepoConfig) {
        self.begin_load(&repo.id);
        self.runner.spawn(Job::Catalog(repo));
    }

    fn spawn_status(&mut self, repo: RepoConfig) {
        self.begin_load(&repo.id);
        self.runner.spawn(Job::Status(repo));
    }

    fn spawn_describe(&mut self, repo: RepoConfig, id: String) {
        self.begin_load(&repo.id);
        self.runner.spawn(Job::Describe(repo, id));
    }

    fn refresh_status(&mut self, source: &str) {
        self.last_sync = Instant::now();
        if let Some(repo) = self
            .repos
            .iter()
            .find(|repo| repo.cfg.id == source)
            .map(|repo| repo.cfg.clone())
        {
            self.spawn_status(repo);
        }
    }

    fn refresh_statuses(&mut self) {
        self.last_sync = Instant::now();
        let repos: Vec<RepoConfig> = self.repos.iter().map(|repo| repo.cfg.clone()).collect();
        for repo in repos {
            self.spawn_status(repo);
        }
    }

    /// Czy minął czas `refresh_minutes` i można sprawdzić aktualizacje w tle?
    fn auto_sync_due(&self) -> bool {
        let interval = Duration::from_secs(self.config.refresh_minutes.saturating_mul(60).max(60));
        !self.repos.is_empty()
            && self.working.is_none()
            && !self.background
            && self.loading.is_empty()
            && self.auth.is_none()
            && self.last_sync.elapsed() >= interval
    }

    /// Cykliczny sync: statusy aktualizacji zawsze, katalogi tylko gdy cache przestarzały.
    fn auto_sync(&mut self) {
        self.last_sync = Instant::now();
        let repos: Vec<RepoConfig> = self.repos.iter().map(|repo| repo.cfg.clone()).collect();
        for repo in repos {
            if cache::is_stale(&repo.id, self.config.refresh_minutes) {
                self.spawn_catalog(repo.clone());
            }
            self.spawn_status(repo);
        }
    }

    fn begin_load(&mut self, source: &str) {
        *self.loading.entry(source.to_owned()).or_insert(0) += 1;
    }

    fn end_load(&mut self, source: &str) {
        let remove = match self.loading.get_mut(source) {
            Some(count) => {
                *count = count.saturating_sub(1);
                *count == 0
            }
            None => false,
        };
        if remove {
            self.loading.remove(source);
        }
    }
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

/// Pozycje menu ☰. Kolejność musi być zgodna z [`App::menu_action`].
fn menu_entries(i18n: &LunaI18n) -> Vec<MenuEntry> {
    vec![
        MenuEntry::action(i18n.tr("Refresh")).shortcut("Ctrl+R"),
        MenuEntry::separator(),
        MenuEntry::action(i18n.tr("Featured")),
        MenuEntry::action(i18n.tr("All apps")),
        MenuEntry::action(i18n.tr("Installed")),
        MenuEntry::action(i18n.tr("Updates")),
        MenuEntry::action(i18n.tr("Select packages")),
        MenuEntry::action(i18n.tr("Status")),
        MenuEntry::separator(),
        MenuEntry::action(i18n.tr("Restore previous version")),
        MenuEntry::action(i18n.tr("Flatpak permissions")),
        MenuEntry::separator(),
        MenuEntry::action(i18n.tr("Open repository configuration")),
        MenuEntry::action(i18n.tr("About")),
    ]
}

fn package_remote(source: &str, repos: &[RepoState]) -> Option<String> {
    repos
        .iter()
        .find(|repo| repo.cfg.id == source)
        .and_then(|repo| repo.cfg.remote.clone())
}

/// Czy operacja w tym źródle będzie wymagała uprawnień administratora.
///
/// Flatpak w trybie użytkownika instaluje bez hasła; systemowy (domyślny dla
/// repozytoriów) prosi o autoryzację przez polkit. Menadżery systemowe zawsze.
fn needs_admin(repo: &RepoConfig) -> bool {
    if repo.backend != BackendKind::Flatpak {
        return true;
    }
    !repo
        .installation
        .as_deref()
        .is_some_and(|scope| scope.eq_ignore_ascii_case("user"))
}

/// Trafność wyniku: dokładne trafienie, prefiks, nazwa, reszta (opis/ID).
fn search_rank(package: &Package, query: &str) -> u8 {
    let id = package.id.to_lowercase();
    let name = package.name.to_lowercase();
    if id == query || name == query {
        0
    } else if id.starts_with(query) || name.starts_with(query) {
        1
    } else if name.contains(query) {
        2
    } else {
        3
    }
}

pub(crate) fn source_icon(backend: BackendKind) -> IconName {
    match backend {
        BackendKind::Flatpak => IconName::Globe,
        BackendKind::Custom => IconName::App,
        _ => IconName::Archive,
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Obsługuje argumenty startowe Sklepu.
///
/// - `--package <id>` / `-p` — otwiera szczegóły pakietu (używane przez launcher
///   przy „Odinstaluj”); akceptuje też `--package=<id>`.
/// - `--search <fraza>` / `-s` — wypełnia wyszukiwanie.
/// - `--updates` — otwiera stronę „Aktualizacje”.
fn apply_cli_args(app: &mut App) {
    let mut package: Option<String> = None;
    let mut search: Option<String> = None;
    let mut updates = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--package" | "-p" => package = args.next(),
            "--search" | "-s" => search = args.next(),
            "--updates" => updates = true,
            _ => {
                if let Some(value) = arg.strip_prefix("--package=") {
                    package = Some(value.to_owned());
                } else if let Some(value) = arg.strip_prefix("--search=") {
                    search = Some(value.to_owned());
                } else if arg == "--page=updates" {
                    updates = true;
                }
            }
        }
    }
    if updates {
        app.go_to(Page::Updates);
    }
    if let Some(query) = search {
        app.page = Page::All;
        app.search.set_text(query);
        app.search_active = true;
        app.dirty = true;
    }
    if let Some(query) = package {
        app.request_package(query);
    }
}

/// Uruchamia Luna Store.
pub fn run() -> Result<(), Box<dyn Error>> {
    let i18n = Rc::new(RefCell::new(crate::i18n::from_config()));
    let title = i18n.borrow().tr("Store").to_owned();
    let poll_i18n = Rc::clone(&i18n);

    let settings = ThemeSettings::load();
    let system_dark = libluna_core::system_dark();

    let mut app = App::with_i18n(StoreConfig::load(), i18n);
    app.start_initial_jobs();
    apply_cli_args(&mut app);
    let mut ui_language = app.language_code();

    let config = AppConfig::new(title)
        .poll(move || poll_i18n.borrow_mut().poll_config())
        .app_id("eu.luna.Store")
        .initial_size(1120, 760)
        .settings(settings)
        .system_dark(system_dark)
        .middle_click_paste(true)
        // Esc zamyka panel szczegółów, a nie cały sklep.
        .escape_to_exit(false);

    run_app(config, move |frame: &mut Frame| {
        let language = app.language_code();
        if language != ui_language {
            ui_language = language;
            let title = app.tr("Store");
            let placeholder = app.tr("Search apps…");
            let i18n = Rc::clone(app.i18n());
            let entries = menu_entries(&i18n.borrow());
            app.runner.set_i18n(&i18n.borrow());
            app.title = title;
            app.search.set_placeholder(placeholder);
            app.menu = Menu::new(entries);
            app.rebuild_nav();
            frame.set_title(app.title.clone());
        }

        app.poll_jobs();
        app.resolve_pending_open();
        crate::ui::handle_events(&mut app, frame.events, frame.size, &frame.theme, frame.text);

        if let Some(text) = app.clipboard_text.take() {
            frame.copy_to_clipboard(text);
        }
        if app.paste_requested {
            app.paste_requested = false;
            frame.paste_from_clipboard();
        }

        app.apply_pending(frame);
        app.tick(frame.delta_time());
        let scroll_anim = app.scroll.tick(frame.delta_time());
        crate::ui::paint(&app, frame.scene, frame.size, &frame.theme, frame.text);

        if scroll_anim {
            frame.request_frame();
        } else if app.needs_frames() {
            // Animacje paneli/powiadomień potrzebują płynnych klatek (60 fps),
            // a postęp zadań wystarczy odświeżać rzadziej.
            let delay = if app.sheet.is_animating() || app.toast.is_animating() {
                Duration::from_millis(16)
            } else {
                Duration::from_millis(80)
            };
            frame.request_frame_after(delay);
        } else {
            frame.request_frame_after(Duration::from_secs(1));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Commands, Enabled, Privilege};
    use crate::model::BackendKind;

    fn repo(id: &str, name: &str, backend: BackendKind) -> RepoConfig {
        RepoConfig {
            id: id.into(),
            name: name.into(),
            backend,
            enabled: Enabled::Yes,
            remote: None,
            installation: None,
            probe: None,
            overrides: Commands::default(),
        }
    }

    fn config(repos: Vec<RepoConfig>) -> StoreConfig {
        StoreConfig {
            refresh_minutes: 60,
            metadata_refresh_hours: 24,
            privilege: Privilege::None,
            featured: vec!["firefox".into()],
            repos,
            path: None,
            warning: None,
        }
    }

    fn test_app() -> App {
        let source = format!("test-{}", std::process::id());
        let mut app = App::from_config(config(vec![repo(&source, "Test", BackendKind::Pacman)]));
        app.raw.insert(
            source.clone(),
            vec![
                RawPackage {
                    id: "firefox".into(),
                    name: "Firefox".into(),
                    version: "130".into(),
                    description: "Web browser".into(),
                    remote: None,
                    category: None,

                    author: None,
                    license: None,
                    homepage: None,
                    image: None,
                },
                RawPackage {
                    id: "gimp".into(),
                    name: "GIMP".into(),
                    version: "2.10".into(),
                    description: "Image editor".into(),
                    remote: None,
                    category: None,

                    author: None,
                    license: None,
                    homepage: None,
                    image: None,
                },
            ],
        );
        app.installed.insert(
            source.clone(),
            [("gimp".to_owned(), "2.10".to_owned())]
                .into_iter()
                .collect(),
        );
        app.updates.insert(
            source.clone(),
            [("gimp".to_owned(), "2.12".to_owned())]
                .into_iter()
                .collect(),
        );
        app.rebuild_source_packages(&source);
        app.data_version += 1;
        app.dirty = true;
        app.rebuild_nav();
        app.sync_view();
        app
    }

    #[test]
    fn merges_catalog_installed_and_updates() {
        let app = test_app();
        assert_eq!(app.packages.len(), 2);
        let firefox = app
            .packages
            .iter()
            .find(|package| package.id == "firefox")
            .unwrap();
        assert!(!firefox.is_installed());
        let gimp = app
            .packages
            .iter()
            .find(|package| package.id == "gimp")
            .unwrap();
        assert!(gimp.is_installed());
        assert_eq!(gimp.update_version.as_deref(), Some("2.12"));
        assert_eq!(app.update_count(), 1);
    }

    #[test]
    fn pages_filter_and_search() {
        let mut app = test_app();
        app.go_to(Page::Installed);
        assert_eq!(app.view.len(), 1);
        app.go_to(Page::Updates);
        assert_eq!(app.view.len(), 1);
        app.go_to(Page::All);
        app.search.set_text("fire");
        app.on_query_changed();
        assert_eq!(app.view.len(), 1);
        assert_eq!(app.packages[app.view[0]].id, "firefox");
        app.search.set_text("nie-ma-takiego");
        app.on_query_changed();
        assert!(app.view.is_empty());
        assert!(app.status_page().is_some());
    }

    #[test]
    fn featured_orders_by_config() {
        let app = test_app();
        assert_eq!(app.page, Page::Featured);
        assert_eq!(app.view.len(), 1);
        assert_eq!(app.packages[app.view[0]].id, "firefox");
    }

    #[test]
    fn search_is_global_not_limited_to_current_page() {
        let mut app = test_app();
        // Strona „Polecane” zawiera tylko Firefoksa, a GIMP ma się znaleźć.
        assert_eq!(app.view.len(), 1);
        app.search.set_text("gimp");
        app.on_query_changed();
        assert_eq!(app.view.len(), 1);
        assert_eq!(app.packages[app.view[0]].id, "gimp");

        // Opis też jest przeszukiwany.
        app.search.set_text("image editor");
        app.on_query_changed();
        assert_eq!(app.packages[app.view[0]].id, "gimp");
    }

    #[test]
    fn bulk_selection_counts_only_actionable_packages() {
        let mut app = test_app();
        app.go_to(Page::All);
        app.toggle_select_mode();
        app.select_all_visible();
        assert_eq!(app.selection.len(), 2);
        // Firefoksa trzeba zainstalować, GIMP ma aktualizację — oba są do zrobienia.
        assert_eq!(app.actionable_count(), 2);

        // Po oznaczeniu Firefoksa jako zainstalowanego (bez aktualizacji)
        // zostaje tylko GIMP.
        let source = app.repos[0].cfg.id.clone();
        app.installed
            .get_mut(&source)
            .unwrap()
            .insert("firefox".into(), "130".into());
        app.rebuild_source_packages(&source);
        app.data_version = app.data_version.wrapping_add(1);
        app.sync_view();
        assert_eq!(app.actionable_count(), 1);
    }

    #[test]
    fn leaving_select_mode_clears_the_selection() {
        let mut app = test_app();
        app.go_to(Page::All);
        app.toggle_select_mode();
        app.select_all_visible();
        assert!(!app.selection.is_empty());
        app.toggle_select_mode();
        assert!(!app.select_mode);
        assert!(app.selection.is_empty());
    }

    #[test]
    fn install_all_without_selection_does_not_start_a_job() {
        let mut app = test_app();
        app.toggle_select_mode();
        app.install_selected();
        assert!(app.working.is_none());
    }

    #[test]
    fn navigation_clears_the_query() {
        let mut app = test_app();
        app.search.set_text("gimp");
        app.on_query_changed();
        app.go_to(Page::Installed);
        assert!(app.search.is_empty());
        assert_eq!(app.view.len(), 1);
        assert_eq!(app.packages[app.view[0]].id, "gimp");
    }

    #[test]
    fn opening_details_advances_sheet_animation() {
        let mut app = test_app();
        let key = app.packages[0].key();
        app.open_details(&key);
        assert!(app.sheet.is_open());
        let before = app.sheet.progress();
        app.tick(0.05);
        assert!(
            app.sheet.progress() > before,
            "panel musi się wysunąć po kliknięciu pakietu"
        );
        for _ in 0..30 {
            app.tick(0.05);
        }
        assert!((app.sheet.progress() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn toast_animation_progresses() {
        let mut app = test_app();
        app.show_toast("Authorization requested".to_owned());
        let before = app.toast.progress();
        app.tick(0.05);
        assert!(app.toast.progress() > before);
    }

    #[test]
    fn admin_hint_follows_privilege_setting() {
        let mut app = test_app();
        let key = app.packages[0].key();
        app.open_details(&key);
        // W testach `Privilege::None` — bez okna hasła.
        assert!(!app.action_requires_admin());
        app.config.privilege = Privilege::Pkexec;
        assert!(app.action_requires_admin());
    }

    #[test]
    fn update_all_asks_before_running() {
        let mut app = test_app();
        assert_eq!(app.update_count(), 1);
        app.update_all();
        assert!(app.confirm_update_all.is_some());
        assert!(app.working.is_none());
        app.answer_update_all(false);
        assert!(app.confirm_update_all.is_none());
        assert!(app.working.is_none());
    }

    #[test]
    fn menu_opens_about_status_and_configuration() {
        let mut app = test_app();
        app.config.path = Some(std::path::PathBuf::from("/tmp/repositories.conf"));

        app.menu_action(13);
        assert!(app.about.is_some());
        app.about = None;

        app.menu_action(12);
        assert!(app.config_info.is_some());
        app.config_info = None;

        app.menu_action(7);
        assert_eq!(app.page, Page::Status);
        assert!(app.view.is_empty());
        assert!(app.status_page().is_none());
    }

    #[test]
    fn finished_operation_is_recorded_in_history() {
        let mut app = test_app();
        app.op_history.push(OpRecord {
            kind: ActionKind::Install,
            name: "Firefox".into(),
            success: true,
            detail: None,
            finished: SystemTime::now(),
        });
        app.go_to(Page::Status);
        assert_eq!(app.op_history.len(), 1);
        assert_eq!(app.op_history[0].name, "Firefox");
    }

    #[test]
    fn installed_package_requires_confirmation_before_removal() {
        let mut app = test_app();
        let source = format!("test-{}", std::process::id());
        // Bez aktualizacji: pierwszy klik w „Usuń” ma tylko uzbroić potwierdzenie,
        // a nie od razu uruchamiać menedżer pakietów.
        app.updates.insert(source.clone(), HashMap::new());
        app.rebuild_source_packages(&source);
        let key = package_key(&source, "gimp");
        app.open_details(&key);
        assert!(!app.confirm_remove);
        app.detail_primary();
        assert!(app.confirm_remove);
        assert!(app.working.is_none());
    }

    #[test]
    fn navigation_history_supports_back_and_forward() {
        let mut app = test_app();
        assert!(!app.can_go_back());
        assert!(!app.can_go_forward());
        app.go_to(Page::All);
        app.go_to(Page::Installed);
        assert!(app.can_go_back());
        app.go_back();
        assert_eq!(app.page, Page::All);
        app.go_back();
        assert_eq!(app.page, Page::Featured);
        assert!(!app.can_go_back());
        assert!(app.can_go_forward());
        app.go_forward();
        assert_eq!(app.page, Page::All);
        app.go_forward();
        assert_eq!(app.page, Page::Installed);
        assert!(!app.can_go_forward());
    }

    #[test]
    fn view_mode_switches_between_grid_and_list() {
        let mut app = test_app();
        assert_eq!(app.view_mode, ViewMode::Grid);
        app.toggle_view_mode();
        assert_eq!(app.view_mode, ViewMode::List);
        app.toggle_view_mode();
        assert_eq!(app.view_mode, ViewMode::Grid);
    }

    #[test]
    fn every_source_has_a_nav_entry() {
        let app = test_app();
        assert!(app
            .nav_pages
            .iter()
            .any(|page| matches!(page, Some(Page::Source(_)))));
    }

    #[test]
    fn auto_sync_waits_for_interval_and_skips_busy_states() {
        let mut app = test_app();
        app.config.refresh_minutes = 1;
        app.loading.clear();
        app.last_sync = Instant::now() - Duration::from_secs(61);
        assert!(app.auto_sync_due());

        app.working = Some("test".into());
        assert!(!app.auto_sync_due());
        app.working = None;

        app.last_sync = Instant::now();
        assert!(!app.auto_sync_due());
    }

    #[test]
    fn package_request_matches_desktop_id_alias() {
        let app = test_app();
        // Launcher przekazuje nazwę pliku `.desktop`, np. `org.gnome.Gimp`.
        assert!(app.find_package("org.gnome.Gimp").is_some());
        assert!(app.find_package("gimp").is_some());
        assert!(app.find_package("org.mozilla.firefox").is_some());
        assert!(app.find_package("nie-ma-takiego").is_none());
    }

    #[test]
    fn rollback_prompt_can_be_cancelled() {
        let mut app = test_app();
        let package = app
            .packages
            .iter()
            .find(|package| package.id == "gimp")
            .cloned()
            .unwrap();
        app.rollback = Some(RollbackPrompt {
            package,
            candidate: Candidate {
                version: "2.8".into(),
                reference: "/cache/gimp-2.8-1-x86_64.pkg.tar.zst".into(),
            },
            dialog: AlertDialog::new("Rollback", "x")
                .button("Restore")
                .button("Cancel"),
        });
        assert!(app.rollback.is_some());
        app.answer_rollback(false);
        assert!(app.rollback.is_none());
        assert!(app.working.is_none());
        assert!(app.auth.is_none());
    }

    #[test]
    fn daemon_update_state_is_merged_into_store() {
        let mut app = test_app();
        let source = app.repos[0].cfg.id.clone();
        let state = updater::UpdateState {
            checked_at: 1,
            total: 2,
            sources: vec![updater::UpdateSource {
                id: source.clone(),
                name: "Test".into(),
                updates: vec![
                    ("firefox".into(), "131".into()),
                    ("gimp".into(), "2.13".into()),
                ],
                warning: None,
                error: None,
            }],
            errors: Vec::new(),
        };
        assert!(app.apply_daemon_state(&state, true));
        assert_eq!(app.update_count(), 2);
        let gimp = app.packages.iter().find(|p| p.id == "gimp").unwrap();
        assert_eq!(gimp.update_version.as_deref(), Some("2.13"));
        // Ponowne nałożenie tego samego stanu niczego nie zmienia.
        assert!(!app.apply_daemon_state(&state, true));
    }

    #[test]
    fn plugins_page_filters_packages_by_category() {
        let overrides = Commands {
            catalog: Some("luna-plugin catalog".into()),
            ..Commands::default()
        };
        let plugins = RepoConfig {
            id: "plugins".into(),
            name: "Plugins".into(),
            backend: BackendKind::Custom,
            enabled: Enabled::Yes,
            remote: None,
            installation: None,
            probe: Some("luna-plugin".into()),
            overrides,
        };
        let mut app = App::from_config(config(vec![plugins]));
        app.raw.insert(
            "plugins".into(),
            vec![
                RawPackage {
                    id: "weather".into(),
                    name: "Weather".into(),
                    version: "1.0.0".into(),
                    description: "Weather widget".into(),
                    remote: None,
                    category: Some("Widgets".into()),

                    author: None,
                    license: None,
                    homepage: None,
                    image: None,
                },
                RawPackage {
                    id: "clock".into(),
                    name: "Clock".into(),
                    version: "1.0.0".into(),
                    description: "Clock widget".into(),
                    remote: None,
                    category: Some("System".into()),

                    author: None,
                    license: None,
                    homepage: None,
                    image: None,
                },
            ],
        );
        app.rebuild_source_packages("plugins");
        app.rebuild_nav();
        assert!(app
            .nav_pages
            .iter()
            .flatten()
            .any(|page| page == &Page::Plugins));
        assert!(!app
            .nav_pages
            .iter()
            .flatten()
            .any(|page| matches!(page, Page::Source(id) if id == "plugins")));

        app.go_to(Page::Plugins);
        assert_eq!(app.page, Page::Plugins);
        assert_eq!(app.view.len(), 2);
        assert_eq!(app.plugin_categories(), vec!["Widgets", "System"]);

        app.set_plugin_category(Some("Widgets".into()));
        assert_eq!(app.view.len(), 1);
        assert_eq!(app.packages[app.view[0]].id, "weather");

        app.set_plugin_category(None);
        assert_eq!(app.view.len(), 2);
    }

    #[test]
    fn rollback_is_only_offered_for_installed_packages() {
        let mut app = test_app();
        let key = app
            .packages
            .iter()
            .find(|package| package.id == "firefox")
            .map(|package| package.key())
            .unwrap();
        // Podgląd katalogu nie ma otwartego panelu szczegółów — ustawiamy ręcznie.
        app.selected = Some(key);
        app.rollback_selected();
        assert!(app.rollback.is_none());
        assert!(app.working.is_none());
    }
}
