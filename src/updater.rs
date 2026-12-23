//! Systemowe sprawdzanie aktualizacji Luna Store.
//!
//! `luna-store-update` jest lekkim, bezokienkowym poleceniem uruchamianym przez
//! systemd (user timer). Odświeża nieaktualne katalogi, odpytuje status każdego
//! aktywnego źródła, zapisuje wynik do wspólnego cache (`updates-state.json`)
//! i — gdy pojawiły się nowe aktualizacje — wysyła powiadomienie systemowe.
//!
//! Otwarty Sklep czyta ten sam plik stanu, więc liczba i lista aktualizacji
//! synchronizują się bez ponownego wywoływania menedżerów pakietów.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::backends;
use crate::cache;
use crate::config::StoreConfig;

/// Nazwa pliku stanu w `$XDG_CACHE_HOME/luna/store`.
pub const STATE_FILE: &str = "updates-state.json";

/// Aktualizacje jednego źródła (repozytorium/menedżera pakietów).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSource {
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// Pary `(identyfikator pakietu, nowa wersja)`.
    #[serde(default)]
    pub updates: Vec<(String, String)>,
    /// Niekrytyczny błąd (np. nie udało się pobrać listy aktualizacji).
    #[serde(default)]
    pub warning: Option<String>,
    /// Źródło nie odpowiedziało — wpis zachowany do diagnostyki.
    #[serde(default)]
    pub error: Option<String>,
}

/// Wynik jednego sprawdzenia aktualizacji.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateState {
    /// Czas sprawdzenia (sekundy UNIX).
    pub checked_at: u64,
    /// Łączna liczba dostępnych aktualizacji.
    pub total: usize,
    pub sources: Vec<UpdateSource>,
    /// Błędy katalogów/statusów (nie blokują powiadomienia o pozostałych źródłach).
    #[serde(default)]
    pub errors: Vec<String>,
}

impl UpdateState {
    /// Liczy `total` na podstawie `sources`.
    pub fn recount(&mut self) {
        self.total = self
            .sources
            .iter()
            .filter(|source| source.error.is_none())
            .map(|source| source.updates.len())
            .sum();
    }
}

/// Ścieżka pliku stanu aktualizacji.
pub fn state_path() -> Option<PathBuf> {
    cache::cache_dir().map(|dir| dir.join(STATE_FILE))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn load_from(path: &std::path::Path) -> Option<UpdateState> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn save_to(path: &std::path::Path, state: &UpdateState) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(state)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(tmp, path)
}

/// Wczytuje ostatni wynik sprawdzenia (jeśli istnieje).
pub fn load_state() -> Option<UpdateState> {
    load_from(&state_path()?)
}

/// Runs one full update check and saves the state without sending notifications.
/// Settings uses this when the user clicks “Check now”; `luna-store-update` adds
/// the notification layer on top of the same state file.
pub fn refresh() -> Result<UpdateState, String> {
    let config = StoreConfig::load();
    if config.active_repos().is_empty() {
        return Err("no active package sources".to_owned());
    }
    let state = check(&config);
    save_state(&state).map_err(|err| err.to_string())?;
    Ok(state)
}

/// Zapisuje stan atomowo (tmp + rename).
pub fn save_state(state: &UpdateState) -> std::io::Result<()> {
    let Some(path) = state_path() else {
        return Ok(());
    };
    save_to(&path, state)
}

/// Czas modyfikacji pliku stanu — pozwala Sklepowi wykryć zmianę bez czytania JSON-a.
pub fn state_mtime() -> Option<SystemTime> {
    let path = state_path()?;
    std::fs::metadata(path).ok()?.modified().ok()
}

/// Czy użytkownik jest w grupie administracyjnej dopuszczonej przez reguły polkit.
fn in_admin_group() -> bool {
    let Ok(output) = std::process::Command::new("id").arg("-nG").output() else {
        return false;
    };
    let groups = String::from_utf8_lossy(&output.stdout);
    groups
        .split_whitespace()
        .any(|group| group == "wheel" || group == "sudo")
}

/// Czy wolno bezinteraktywnie odświeżyć metadane (pkexec + reguła Luna Store).
fn can_refresh_metadata() -> bool {
    if !crate::admin::pkexec_usable() || !in_admin_group() {
        return false;
    }
    [
        "/etc/polkit-1/rules.d/49-luna-store.rules",
        "/usr/share/polkit-1/rules.d/49-luna-store.rules",
    ]
    .iter()
    .any(|path| std::path::Path::new(path).is_file())
}

/// Odświeża metadane repozytoriów, jeśli minęło `metadata_refresh_hours`.
///
/// Robimy to tylko wtedy, gdy pkexec działa i użytkownik ma regułę polkit
/// (grupa wheel/sudo) — dzięki temu daemon nigdy nie wyświetla okna hasła
/// w tle. Błędy pojedynczych menedżerów nie przerywają sprawdzania.
fn refresh_metadata(config: &StoreConfig) -> Vec<String> {
    let mut errors = Vec::new();
    if !cache::metadata_refresh_due(config.metadata_refresh_hours) {
        return errors;
    }
    if !can_refresh_metadata() {
        return errors;
    }
    let settings = backends::WorkerSettings::new(crate::config::Privilege::Pkexec);
    let mut attempted = false;
    for repo in config.active_repos() {
        let Some(operation) = backends::metadata_refresh_command(&repo) else {
            continue;
        };
        attempted = true;
        if let Err(err) = backends::execute(settings.clone(), &[operation]) {
            errors.push(format!("{}: odświeżenie metadanych: {err}", repo.name));
        }
    }
    if attempted {
        cache::mark_metadata_refreshed();
    }
    errors
}

/// Sprawdza aktualizacje dla wszystkich aktywnych źródeł.
///
/// Katalogi odświeżamy tylko, gdy cache jest pusty lub starszy niż
/// `refresh_minutes` — tak samo jak robi to otwarty Sklep. Sąsiednie źródła
/// odpytujemy sekwencyjnie: menedżery pakietów i tak blokują własne bazy.
pub fn check(config: &StoreConfig) -> UpdateState {
    let mut sources = Vec::new();
    let mut errors = refresh_metadata(config);

    for repo in config.active_repos() {
        let cached_empty = cache::load(&repo.id, repo.backend).is_empty();
        if cached_empty || cache::is_stale(&repo.id, config.refresh_minutes) {
            match backends::catalog(&repo) {
                Ok(packages) => {
                    if !packages.is_empty() {
                        cache::save(&repo.id, repo.backend, &packages);
                    }
                }
                Err(err) => errors.push(format!("{}: katalog: {err}", repo.name)),
            }
        }

        match backends::status(&repo) {
            Ok(status) => {
                sources.push(UpdateSource {
                    id: repo.id,
                    name: repo.name,
                    updates: status.updates,
                    warning: status.warning,
                    error: None,
                });
            }
            Err(err) => {
                errors.push(format!("{}: status: {err}", repo.name));
                sources.push(UpdateSource {
                    id: repo.id,
                    name: repo.name,
                    updates: Vec::new(),
                    warning: None,
                    error: Some(err),
                });
            }
        }
    }

    let mut state = UpdateState {
        checked_at: now_unix(),
        total: 0,
        sources,
        errors,
    };
    state.recount();
    state
}

/// Wysyła powiadomienie, gdy liczba aktualizacji wzrosła od ostatniego razu.
///
/// Współdzieli licznik `notified-updates` ze Sklepem, więc otwarty Sklep nie
/// powtórzy tego samego powiadomienia. Zwraca `Ok(true)`, gdy powiadomienie
/// zostało wysłane (albo `Ok(false)`, gdy nie było czego powiadamiać).
pub fn notify_if_increased(
    i18n: &libluna_i18n::LunaI18n,
    state: &UpdateState,
) -> Result<bool, String> {
    let previous = cache::load_notified_updates();
    let current = state.total;

    if current > previous {
        crate::notify::updates_available_blocking(i18n, current)?;
        cache::save_notified_updates(current);
        return Ok(true);
    }

    if current != previous {
        // Liczba spadła (np. aktualizacje zainstalowano poza Sklepem) —
        // zapisujemy nowy stan, żeby następny wzrost znów powiadomił.
        cache::save_notified_updates(current);
    }
    Ok(false)
}

/// Uruchamia jedno sprawdzenie aktualizacji (tryb systemd oneshot).
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut notify = true;
    let mut print_json = false;

    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--no-notify" => notify = false,
            "--json" => print_json = true,
            "-h" | "--help" => {
                println!(
                    "Użycie: luna-store-update [--no-notify] [--json]\n\n\
                     Sprawdza aktualizacje dla aktywnych źródeł z konfiguracji Luna Store,\n\
                     zapisuje stan w cache i wysyła powiadomienie o nowych aktualizacjach."
                );
                return Ok(());
            }
            other => {
                eprintln!("luna-store-update: nieznana opcja: {other}");
                std::process::exit(2);
            }
        }
    }

    let config = StoreConfig::load();
    if config.active_repos().is_empty() {
        eprintln!("luna-store-update: brak aktywnych źródeł pakietów");
        return Ok(());
    }

    let state = check(&config);
    save_state(&state)?;

    if print_json {
        println!("{}", serde_json::to_string_pretty(&state)?);
    } else {
        println!(
            "luna-store-update: sprawdzono {} źródeł, aktualizacji: {}",
            state.sources.len(),
            state.total
        );
    }

    if notify {
        let i18n = crate::i18n::from_config();
        match notify_if_increased(&i18n, &state) {
            Ok(true) => println!("luna-store-update: wysłano powiadomienie o aktualizacjach"),
            Ok(false) => {}
            Err(err) => {
                // Brak sesyjnej magistrali (np. sprawdzenie przed zalogowaniem do
                // powłoki) nie jest błędem krytycznym: stan i cache są już świeże,
                // a kolejny przebieg spróbuje powiadomić ponownie.
                eprintln!("luna-store-update: nie wysłano powiadomienia: {err}");
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_roundtrip_and_recount() {
        let state = UpdateState {
            checked_at: 42,
            total: 0,
            sources: vec![
                UpdateSource {
                    id: "arch".into(),
                    name: "Arch".into(),
                    updates: vec![("bash".into(), "5.3".into())],
                    warning: None,
                    error: None,
                },
                UpdateSource {
                    id: "flatpak".into(),
                    name: "Flatpak".into(),
                    updates: vec![("org.gimp.GIMP".into(), "2.11".into())],
                    warning: Some("test".into()),
                    error: None,
                },
                UpdateSource {
                    id: "broken".into(),
                    name: "Broken".into(),
                    updates: vec![("ignored".into(), "1".into())],
                    warning: None,
                    error: Some("boom".into()),
                },
            ],
            errors: vec!["broken: status: boom".into()],
        };
        let json = serde_json::to_string(&state).unwrap();
        let mut loaded: UpdateState = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.checked_at, 42);
        assert_eq!(loaded.sources.len(), 3);
        loaded.recount();
        assert_eq!(loaded.total, 2, "błąd źródła nie liczy się do aktualizacji");
    }

    #[test]
    fn save_and_load_state_file_roundtrip() {
        let dir =
            std::env::temp_dir().join(format!("luna-store-updater-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(STATE_FILE);
        let state = UpdateState {
            checked_at: 7,
            total: 1,
            sources: vec![UpdateSource {
                id: "s".into(),
                name: "S".into(),
                updates: vec![("pkg".into(), "2".into())],
                warning: None,
                error: None,
            }],
            errors: Vec::new(),
        };
        save_to(&path, &state).unwrap();
        assert_eq!(load_from(&path), Some(state));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
