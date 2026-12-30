//! Konfiguracja sklepu wczytywana z pliku.
//!
//! Format jest celowo prosty (INI/TOML-podobny): sekcje `[store]`,
//! `[repository.<id>]` i pary `klucz = wartość`. Dzięki temu plik da się
//! edytować ręcznie i nie ciągniemy do aplikacji parsera TOML.
//!
//! Najważniejsza zasada: **lista repozytoriów pochodzi z pliku**, a nie z kodu.
//! Wbudowane wartości są tylko fallbackiem, gdy żadnego pliku nie ma.

use std::path::{Path, PathBuf};

use crate::model::BackendKind;

/// Wbudowana konfiguracja — identyczna z `data/repositories.conf`.
pub const DEFAULT_CONFIG: &str = include_str!("../data/repositories.conf");

/// Czy repozytorium ma być włączone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enabled {
    /// Włącz, gdy menedżer pakietów jest dostępny.
    Auto,
    Yes,
    No,
}

impl Enabled {
    fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "yes" | "true" | "1" | "on" | "tak" => Self::Yes,
            "no" | "false" | "0" | "off" | "nie" => Self::No,
            _ => Self::Auto,
        }
    }
}

/// Sposób podnoszenia uprawnień przy instalacji/usuwaniu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Privilege {
    Auto,
    Pkexec,
    Sudo,
    None,
}

impl Privilege {
    fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "pkexec" | "polkit" => Self::Pkexec,
            "sudo" => Self::Sudo,
            "none" | "brak" | "no" => Self::None,
            _ => Self::Auto,
        }
    }
}

/// Opcjonalne nadpisania poleceń backendu.
///
/// Puste pole = użyj wbudowanej implementacji. Nadpisania dostają dane w formacie
/// TSV (szczegóły w `docs/store.md`), więc każdy system można podłączyć bez
/// rekompilacji sklepu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Commands {
    pub catalog: Option<String>,
    pub installed: Option<String>,
    pub updates: Option<String>,
    pub install: Option<String>,
    pub remove: Option<String>,
    pub update: Option<String>,
    pub update_all: Option<String>,
}

/// Jedno źródło pakietów.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoConfig {
    pub id: String,
    pub name: String,
    pub backend: BackendKind,
    pub enabled: Enabled,
    /// Repozytorium Flatpaka (np. `flathub`).
    pub remote: Option<String>,
    /// `system` albo `user` — wymusza instalację Flatpaka.
    pub installation: Option<String>,
    /// Program sprawdzany przy `enabled = auto` (zamiast domyślnego).
    pub probe: Option<String>,
    pub overrides: Commands,
}

impl RepoConfig {
    /// Czy to źródło wtyczek Lua (`luna-plugin`)?
    pub fn is_plugins(&self) -> bool {
        self.id == "plugins"
            || self
                .overrides
                .catalog
                .as_deref()
                .is_some_and(|cmd| cmd.contains("luna-plugin"))
    }

    pub fn is_active(&self) -> bool {
        match self.enabled {
            Enabled::Yes => true,
            Enabled::No => false,
            Enabled::Auto => {
                let probe = self
                    .probe
                    .as_deref()
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| self.backend.executable());
                !probe.is_empty() && which(probe).is_some()
            }
        }
    }
}

/// Cała konfiguracja sklepu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreConfig {
    pub refresh_minutes: u64,
    /// Co ile godzin daemon może odświeżyć metadane repozytoriów (0 = wyłączone).
    pub metadata_refresh_hours: u64,
    pub privilege: Privilege,
    /// Tokeny polecanych aplikacji (kolejność = kolejność na stronie „Odkrywaj”).
    pub featured: Vec<String>,
    pub repos: Vec<RepoConfig>,
    /// Plik, z którego wczytano konfigurację (do diagnostyki/UI).
    pub path: Option<PathBuf>,
    pub warning: Option<String>,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self::parse(DEFAULT_CONFIG)
    }
}

impl StoreConfig {
    /// Wczytuje konfigurację z pliku, a gdy go brak — zapisuje domyślną kopię
    /// w katalogu użytkownika i używa jej.
    pub fn load() -> Self {
        if let Some(path) = std::env::var_os("LUNA_STORE_CONFIG")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
        {
            return match std::fs::read_to_string(&path) {
                Ok(text) => {
                    let mut config = Self::parse(&text);
                    config.merge_builtin_plugins();
                    if let Some(plugin) =
                        config.repos.iter().find(|repo| repo.is_plugins()).cloned()
                    {
                        let _ = persist_plugin_commands(&path, &plugin);
                    }
                    config.path = Some(path);
                    config
                }
                Err(err) => Self {
                    warning: Some(format!("{}: {err}", path.display())),
                    ..Self::default()
                },
            };
        }

        let mut candidates = Vec::new();
        if let Some(path) = user_config_path() {
            candidates.push(path);
        }
        candidates.push(PathBuf::from("/etc/luna/store/repositories.conf"));
        for dir in data_dirs() {
            candidates.push(dir.join("luna/store/repositories.conf"));
        }

        for path in candidates {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut config = Self::parse(&text);
            if config.repos.is_empty() {
                continue;
            }
            config.merge_builtin_plugins();
            if let Some(plugin) = config.repos.iter().find(|repo| repo.is_plugins()).cloned() {
                let _ = persist_plugin_commands(&path, &plugin);
            }
            config.path = Some(path);
            return config;
        }

        Self {
            path: write_default_config(),
            ..Self::default()
        }
    }

    /// Starsze pliki konfiguracyjne użytkownika nie znają źródła wtyczek.
    ///
    /// Dokładamy `Plugins` z wartości wbudowanych, a kategorie z dawnych
    /// wersji (`plugins-widgets`, …) usuwamy — teraz kategorie są filtrem na
    /// stronie „Plugins” w sklepie, a nie osobnymi źródłami (dublowałyby pakiety).
    fn merge_builtin_plugins(&mut self) {
        const LEGACY: [&str; 6] = [
            "plugins-widgets",
            "plugins-system",
            "plugins-media",
            "plugins-productivity",
            "plugins-development",
            "plugins-other",
        ];
        self.repos
            .retain(|repo| !LEGACY.contains(&repo.id.as_str()));
        let Some(builtin) = Self::parse(DEFAULT_CONFIG)
            .repos
            .into_iter()
            .find(|repo| repo.is_plugins())
        else {
            return;
        };
        if let Some(existing) = self.repos.iter_mut().find(|repo| repo.is_plugins()) {
            // Starsze pliki użytkownika mają źródło `plugins` bez nowszych
            // poleceń (`update_cmd`, `update_all_cmd`). Dopełniamy tylko puste
            // pola, nie nadpisując świadomych ustawień użytkownika.
            merge_missing(&mut existing.overrides.catalog, &builtin.overrides.catalog);
            merge_missing(
                &mut existing.overrides.installed,
                &builtin.overrides.installed,
            );
            merge_missing(&mut existing.overrides.updates, &builtin.overrides.updates);
            merge_missing(&mut existing.overrides.install, &builtin.overrides.install);
            merge_missing(&mut existing.overrides.remove, &builtin.overrides.remove);
            merge_missing(&mut existing.overrides.update, &builtin.overrides.update);
            merge_missing(
                &mut existing.overrides.update_all,
                &builtin.overrides.update_all,
            );
            if existing.probe.is_none() {
                existing.probe = builtin.probe;
            }
            if existing.backend != BackendKind::Custom {
                existing.backend = builtin.backend;
            }
            return;
        }
        self.repos.push(builtin);
    }

    pub fn parse(src: &str) -> Self {
        let mut config = Self {
            refresh_minutes: 60,
            metadata_refresh_hours: 24,
            privilege: Privilege::Auto,
            featured: Vec::new(),
            repos: Vec::new(),
            path: None,
            warning: None,
        };
        let mut section: Option<String> = None;
        let mut current: Option<(String, Vec<(String, String)>)> = None;
        let mut blocks: Vec<(String, Vec<(String, String)>)> = Vec::new();

        for raw in src.lines() {
            let line = raw.trim().trim_start_matches('\u{feff}');
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                if let Some(block) = current.take() {
                    blocks.push(block);
                }
                let name = line[1..line.len() - 1].trim().to_ascii_lowercase();
                section = Some(name.clone());
                current = name
                    .strip_prefix("repository.")
                    .map(|id| (id.trim().to_owned(), Vec::new()));
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            match section.as_deref() {
                Some("store") => match key.as_str() {
                    "refresh_minutes" | "refresh" => {
                        if let Ok(minutes) = value.parse::<u64>() {
                            config.refresh_minutes = minutes.max(1);
                        }
                    }
                    "metadata_refresh_hours" | "metadata_refresh" => {
                        if let Ok(hours) = value.parse::<u64>() {
                            config.metadata_refresh_hours = hours;
                        }
                    }
                    "privilege" => config.privilege = Privilege::parse(value),
                    "featured" | "recommended" => {
                        config.featured = split_list(value);
                    }
                    _ => {}
                },
                Some("featured") => {
                    if matches!(key.as_str(), "items" | "packages" | "apps") {
                        config.featured = split_list(value);
                    }
                }
                Some(_) => {
                    // Ten wariant obsługuje wyłącznie `[repository.*]`.
                    if let Some(block) = current.as_mut() {
                        block.1.push((key, value.to_owned()));
                    }
                }
                None => {}
            }
        }
        if let Some(block) = current.take() {
            blocks.push(block);
        }

        for (id, fields) in blocks {
            if let Some(repo) = build_repo(id, fields) {
                // Ostatnia definicja tego samego id wygrywa (jak w większości plików conf).
                config.repos.retain(|r| r.id != repo.id);
                config.repos.push(repo);
            }
        }
        config
    }

    /// Aktywne źródła w kolejności z pliku.
    pub fn active_repos(&self) -> Vec<RepoConfig> {
        self.repos
            .iter()
            .filter(|repo| repo.is_active())
            .cloned()
            .collect()
    }
}

fn build_repo(id: String, fields: Vec<(String, String)>) -> Option<RepoConfig> {
    let mut backend = None;
    let mut name = id.clone();
    let mut enabled = Enabled::Auto;
    let mut remote = None;
    let mut installation = None;
    let mut probe = None;
    let mut overrides = Commands::default();

    for (key, value) in fields {
        match key.as_str() {
            "backend" | "type" => backend = BackendKind::parse(&value),
            "name" | "label" => {
                if !value.is_empty() {
                    name = value;
                }
            }
            "enabled" => enabled = Enabled::parse(&value),
            "remote" => remote = non_empty(value),
            "installation" | "install_scope" => installation = non_empty(value),
            "probe" | "detect" => probe = non_empty(value),
            "catalog_cmd" | "list_cmd" | "search_cmd" => overrides.catalog = non_empty(value),
            "installed_cmd" => overrides.installed = non_empty(value),
            "updates_cmd" => overrides.updates = non_empty(value),
            "install_cmd" => overrides.install = non_empty(value),
            "remove_cmd" => overrides.remove = non_empty(value),
            "update_cmd" => overrides.update = non_empty(value),
            "update_all_cmd" | "upgrade_cmd" => overrides.update_all = non_empty(value),
            _ => {}
        }
    }

    let backend = backend?;
    Some(RepoConfig {
        id,
        name,
        backend,
        enabled,
        remote,
        installation,
        probe,
        overrides,
    })
}

fn non_empty(value: String) -> Option<String> {
    (!value.trim().is_empty()).then_some(value.trim().to_owned())
}

fn split_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|item| item.trim().to_lowercase())
        .filter(|item| !item.is_empty())
        .collect()
}

pub fn user_config_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join("luna/store/repositories.conf"));
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".config/luna/store/repositories.conf"))
}

fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    // XDG: dane użytkownika (`~/.local/share`) są przed katalogami systemowymi.
    if let Some(home) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(home));
    } else if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share"));
    }
    if let Some(system) = std::env::var_os("XDG_DATA_DIRS").filter(|v| !v.is_empty()) {
        dirs.extend(std::env::split_paths(&system));
    } else {
        dirs.push(PathBuf::from("/usr/local/share"));
        dirs.push(PathBuf::from("/usr/share"));
    }
    dirs
}

fn merge_missing(ours: &mut Option<String>, builtin: &Option<String>) {
    if ours.is_none() {
        *ours = builtin.clone();
    }
}

/// Dopisuje brakujące polecenia (`update_cmd`, `update_all_cmd`, …) do
/// sekcji `[repository.plugins]` w pliku użytkownika, zachowując komentarze i
/// pozostałe wpisy. Dzięki temu aktualizacja Sklepu sama naprawia stary plik.
fn persist_plugin_commands(path: &Path, plugin: &RepoConfig) -> std::io::Result<()> {
    let text = std::fs::read_to_string(path)?;
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let pairs: [(&str, Option<&str>); 7] = [
        ("catalog_cmd", plugin.overrides.catalog.as_deref()),
        ("installed_cmd", plugin.overrides.installed.as_deref()),
        ("updates_cmd", plugin.overrides.updates.as_deref()),
        ("install_cmd", plugin.overrides.install.as_deref()),
        ("remove_cmd", plugin.overrides.remove.as_deref()),
        ("update_cmd", plugin.overrides.update.as_deref()),
        ("update_all_cmd", plugin.overrides.update_all.as_deref()),
    ];

    let mut section_start: Option<usize> = None;
    let mut section_end = lines.len();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let name = trimmed[1..trimmed.len() - 1].trim().to_ascii_lowercase();
            if name == "repository.plugins" {
                section_start = Some(index);
            } else if let Some(start) = section_start {
                if index > start {
                    section_end = index;
                    break;
                }
            }
        }
    }

    if let Some(start) = section_start {
        let mut present = std::collections::BTreeSet::new();
        for line in &lines[start + 1..section_end] {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
                continue;
            }
            if let Some((key, _)) = trimmed.split_once('=') {
                present.insert(key.trim().to_ascii_lowercase());
            }
        }
        let additions: Vec<String> = pairs
            .iter()
            .filter_map(|(key, value)| {
                let value = (*value)?;
                (!present.contains(*key)).then(|| format!("{key} = {value}"))
            })
            .collect();
        if additions.is_empty() {
            return Ok(());
        }
        lines.splice(section_end..section_end, additions);
    } else {
        if lines.last().is_some_and(|line| !line.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push("[repository.plugins]".to_owned());
        lines.push(format!("name = {}", plugin.name));
        lines.push("backend = custom".to_owned());
        lines.push(format!(
            "probe = {}",
            plugin.probe.as_deref().unwrap_or("luna-plugin")
        ));
        lines.push("enabled = auto".to_owned());
        for (key, value) in pairs {
            if let Some(value) = value {
                lines.push(format!("{key} = {value}"));
            }
        }
    }

    let mut output = lines.join("\n");
    if !output.ends_with('\n') {
        output.push('\n');
    }
    std::fs::write(path, output)
}

fn write_default_config() -> Option<PathBuf> {
    let path = user_config_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    std::fs::write(&path, DEFAULT_CONFIG).ok()?;
    Some(path)
}

/// Znajduje program w `PATH` (albo sprawdza ścieżkę bezwzględną).
pub fn which(program: &str) -> Option<PathBuf> {
    let program = program.trim();
    if program.is_empty() {
        return None;
    }
    let path = Path::new(program);
    if path.components().count() > 1 {
        return is_executable(path).then(|| path.to_path_buf());
    }
    if let Some(dirs) = std::env::var_os("PATH") {
        if let Some(found) = std::env::split_paths(&dirs)
            .map(|dir| dir.join(program))
            .find(|candidate| is_executable(candidate))
        {
            return Some(found);
        }
    }
    // Menedżery/`pkexec` bywają w `sbin`, a aplikacje z sesji graficznej dostają
    // czasem zawężony PATH — sprawdzamy więc także standardowe katalogi systemowe.
    const FALLBACK_DIRS: [&str; 6] = [
        "/usr/local/sbin",
        "/usr/local/bin",
        "/usr/sbin",
        "/usr/bin",
        "/sbin",
        "/bin",
    ];
    FALLBACK_DIRS
        .iter()
        .map(|dir| Path::new(dir).join(program))
        .find(|candidate| is_executable(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
# komentarz
[store]
refresh_minutes = 15
privilege = pkexec
featured = firefox, gimp ,, vlc

[repository.test]
name = Test OS
backend = pacman
enabled = yes

[repository.custom]
name = Own
backend = custom
probe = /bin/sh
enabled = auto
catalog_cmd = sh -c 'echo hi'
install_cmd = pkexec own install {package}
remove_cmd = pkexec own remove {package}
update_all_cmd = pkexec own upgrade
"#;

    #[test]
    fn parses_store_and_repositories() {
        let config = StoreConfig::parse(SAMPLE);
        assert_eq!(config.refresh_minutes, 15);
        assert_eq!(config.metadata_refresh_hours, 24);
        assert_eq!(config.privilege, Privilege::Pkexec);
        assert_eq!(config.featured, vec!["firefox", "gimp", "vlc"]);
        assert_eq!(config.repos.len(), 2);
        let test = &config.repos[0];
        assert_eq!(test.id, "test");
        assert_eq!(test.name, "Test OS");
        assert_eq!(test.backend, BackendKind::Pacman);
        assert_eq!(test.enabled, Enabled::Yes);
    }

    #[test]
    fn parses_custom_command_overrides() {
        let config = StoreConfig::parse(SAMPLE);
        let custom = config.repos.iter().find(|r| r.id == "custom").unwrap();
        assert_eq!(custom.backend, BackendKind::Custom);
        assert_eq!(custom.probe.as_deref(), Some("/bin/sh"));
        assert_eq!(custom.overrides.catalog.as_deref(), Some("sh -c 'echo hi'"));
        assert_eq!(
            custom.overrides.install.as_deref(),
            Some("pkexec own install {package}")
        );
    }

    #[test]
    fn merges_builtin_plugins_into_old_user_config() {
        // Stary plik użytkownika: bez źródła pluginów, ale z legacy kategoriami.
        let old = "[repository.pacman]\nname = Arch\nbackend = pacman\n\
[repository.plugins-widgets]\nname = Plugins · Widgets\nbackend = custom\n\
probe = luna-plugin\nenabled = auto\ncatalog_cmd = luna-plugin catalog --category Widgets\n";
        let mut config = StoreConfig::parse(old);
        config.merge_builtin_plugins();
        assert!(!config.repos.iter().any(|r| r.id == "plugins-widgets"));
        let plugins: Vec<_> = config.repos.iter().filter(|r| r.is_plugins()).collect();
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].id, "plugins");

        // Plik już ze źródłem `plugins` nie dostaje duplikatu.
        let mut existing = StoreConfig::parse(DEFAULT_CONFIG);
        existing.merge_builtin_plugins();
        assert_eq!(existing.repos.iter().filter(|r| r.is_plugins()).count(), 1);
    }

    #[test]
    fn fills_missing_plugin_update_commands_in_old_user_config() {
        let old = "[repository.plugins]\nname = Plugins\nbackend = custom\n\
probe = luna-plugin\nenabled = auto\ncatalog_cmd = luna-plugin catalog\n\
installed_cmd = luna-plugin list\nupdates_cmd = luna-plugin updates\n\
install_cmd = luna-plugin install {package}\nremove_cmd = luna-plugin remove {package}\n";
        let mut config = StoreConfig::parse(old);
        config.merge_builtin_plugins();
        let plugins: Vec<_> = config.repos.iter().filter(|r| r.is_plugins()).collect();
        assert_eq!(plugins.len(), 1);
        assert_eq!(
            plugins[0].overrides.update.as_deref(),
            Some("luna-plugin update {package}")
        );
        assert_eq!(
            plugins[0].overrides.update_all.as_deref(),
            Some("luna-plugin update")
        );

        // Własne polecenie użytkownika zostaje nietknięte.
        let custom = old.replace(
            "remove_cmd = luna-plugin remove {package}\n",
            "remove_cmd = luna-plugin remove {package}\nupdate_cmd = my-update {package}\n",
        );
        let mut config = StoreConfig::parse(&custom);
        config.merge_builtin_plugins();
        let plugin = config.repos.iter().find(|r| r.is_plugins()).unwrap();
        assert_eq!(
            plugin.overrides.update.as_deref(),
            Some("my-update {package}")
        );
        assert_eq!(
            plugin.overrides.update_all.as_deref(),
            Some("luna-plugin update")
        );
    }

    #[test]
    fn migrates_old_plugin_config_file_automatically() {
        let dir = std::env::temp_dir().join(format!(
            "luna-store-repositories-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("repositories.conf");
        let old = "# komentarz użytkownika\n[repository.plugins]\nname = Plugins\n\
backend = custom\nprobe = luna-plugin\nenabled = auto\n\
catalog_cmd = luna-plugin catalog\ninstalled_cmd = luna-plugin list\n\
updates_cmd = luna-plugin updates\ninstall_cmd = luna-plugin install {package}\n\
remove_cmd = luna-plugin remove {package}\n";
        std::fs::write(&path, old).unwrap();
        let mut config = StoreConfig::parse(old);
        config.merge_builtin_plugins();
        let plugin = config.repos.iter().find(|repo| repo.is_plugins()).unwrap();
        persist_plugin_commands(&path, plugin).unwrap();
        let migrated = std::fs::read_to_string(&path).unwrap();
        assert!(migrated.contains("# komentarz użytkownika"));
        assert!(migrated.contains("update_cmd = luna-plugin update {package}"));
        assert!(migrated.contains("update_all_cmd = luna-plugin update"));
        // Ponowny zapis niczego już nie dopisuje.
        persist_plugin_commands(&path, plugin).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), migrated);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn builtin_defaults_cover_all_major_backends() {
        let config = StoreConfig::default();
        for backend in [
            BackendKind::Pacman,
            BackendKind::Pag,
            BackendKind::Apt,
            BackendKind::Dnf,
            BackendKind::Emerge,
            BackendKind::Flatpak,
        ] {
            assert!(
                config.repos.iter().any(|r| r.backend == backend),
                "brak backendu {backend}"
            );
        }
    }

    #[test]
    fn enabled_modes_and_probe_work() {
        let mut repo = RepoConfig {
            id: "x".into(),
            name: "X".into(),
            backend: BackendKind::Custom,
            enabled: Enabled::Auto,
            remote: None,
            installation: None,
            probe: None,
            overrides: Commands::default(),
        };
        assert!(!repo.is_active());
        repo.probe = Some("/bin/sh".into());
        assert!(repo.is_active());
        repo.enabled = Enabled::No;
        assert!(!repo.is_active());
        repo.enabled = Enabled::Yes;
        assert!(repo.is_active());
    }

    #[test]
    fn which_supports_absolute_and_path_lookup() {
        assert!(which("/bin/sh").is_some());
        assert!(which("sh").is_some());
        assert!(which("na-pewno-nie-ma-takiego-programu-xyz").is_none());
    }

    #[test]
    fn parse_keeps_last_definition_of_same_id() {
        let config = StoreConfig::parse(
            "[repository.a]\nbackend = pacman\nenabled = no\n\
             [repository.a]\nname = Drugi\nbackend = apt\nenabled = no\n",
        );
        assert_eq!(config.repos.len(), 1);
        assert_eq!(config.repos[0].name, "Drugi");
        assert_eq!(config.repos[0].backend, BackendKind::Apt);
    }
}
