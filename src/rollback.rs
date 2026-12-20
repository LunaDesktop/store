//! Historia wersji (rollback) i uprawnienia Flatpaka.
//!
//! Ten moduł nie dotyka UI. Parsery są czyste i testowalne, a wykonanie poleceń
//! ogranicza się do **odczytu** (lista wersji, `flatpak info`). Sama zmiana
//! wersji jest zwracana jako [`Operation`] i uruchamiana przez wątek roboczy.

use std::path::Path;
use std::process::Command;

use crate::backends::Operation;
use crate::config::RepoConfig;
use crate::model::{compare_versions, BackendKind};

/// Jedna starsza wersja możliwa do przywrócenia.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Czytelna wersja (np. `121.0-1`, `46.0`, `1.2.3`).
    pub version: String,
    /// To, co trafia do polecenia: plik `.pkg.tar.*`, `pkg=wersja`, wersja DNF
    /// albo hash commita Flatpaka.
    pub reference: String,
}

/// Lista starszych wersji dostępnych lokalnie (cache, apt, dnf, Flatpak).
pub fn candidates(repo: &RepoConfig, id: &str) -> Result<Vec<Candidate>, String> {
    let mut list = match repo.backend {
        BackendKind::Pacman | BackendKind::Pag => pacman_cached(id),
        BackendKind::Apt => apt_candidates(id)?,
        BackendKind::Dnf => dnf_candidates(id)?,
        BackendKind::Flatpak => flatpak_candidates(repo, id)?,
        BackendKind::Emerge => {
            return Err("Rollback nie jest obsługiwany dla Gentoo (emerge)".to_owned())
        }
        BackendKind::Custom => {
            return Err("Rollback nie jest obsługiwany dla własnego backendu".to_owned())
        }
    };
    list.sort_by(|a, b| compare_versions(&b.version, &a.version));
    list.dedup_by(|a, b| a.version == b.version);
    Ok(list)
}

/// Buduje polecenie przywrócenia wybranej wersji.
pub fn operation(repo: &RepoConfig, id: &str, candidate: &Candidate) -> Result<Operation, String> {
    let op = match repo.backend {
        BackendKind::Pacman | BackendKind::Pag => Operation {
            program: "pacman".to_owned(),
            args: vec![
                "-U".to_owned(),
                "--noconfirm".to_owned(),
                "--".to_owned(),
                candidate.reference.clone(),
            ],
            privileged: true,
        },
        BackendKind::Apt => Operation {
            program: "apt-get".to_owned(),
            args: vec![
                "install".to_owned(),
                "-y".to_owned(),
                "--allow-downgrades".to_owned(),
                "--".to_owned(),
                format!("{id}={}", candidate.reference),
            ],
            privileged: true,
        },
        BackendKind::Dnf => Operation {
            program: "dnf".to_owned(),
            args: vec![
                "downgrade".to_owned(),
                "-y".to_owned(),
                "--".to_owned(),
                format!("{id}-{}", candidate.reference),
            ],
            privileged: true,
        },
        BackendKind::Flatpak => {
            let mut args = vec![
                "update".to_owned(),
                "-y".to_owned(),
                format!("--commit={}", candidate.reference),
            ];
            if let Some(scope) = &repo.installation {
                if scope.eq_ignore_ascii_case("user") {
                    args.push("--user".to_owned());
                } else if scope.eq_ignore_ascii_case("system") {
                    args.push("--system".to_owned());
                }
            }
            args.push(id.to_owned());
            Operation {
                program: "flatpak".to_owned(),
                args,
                privileged: false,
            }
        }
        BackendKind::Emerge | BackendKind::Custom => {
            return Err("Rollback nie jest obsługiwany dla tego backendu".to_owned())
        }
    };
    Ok(op)
}

/// Uprawnienia zainstalowanej aplikacji Flatpak (`flatpak info --show-permissions`).
pub fn flatpak_permissions(repo: &RepoConfig, id: &str) -> Result<String, String> {
    let mut command = Command::new("flatpak");
    command.args(["info", "--show-permissions"]);
    if let Some(scope) = &repo.installation {
        if scope.eq_ignore_ascii_case("user") {
            command.arg("--user");
        } else if scope.eq_ignore_ascii_case("system") {
            command.arg("--system");
        }
    }
    command.arg(id);
    let output = command.output().map_err(|err| format!("flatpak: {err}"))?;
    if !output.status.success() {
        return Err(text_or_status(&output.stderr, output.status));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

// ── Wykonanie zapytań ────────────────────────────────────────────────────────

fn pacman_cached(id: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    for dir in ["/var/cache/pacman/pkg", "/var/cache/pag/pkg"] {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        out.extend(parse_pacman_cache(id, &names, dir));
    }
    out
}

fn apt_candidates(id: &str) -> Result<Vec<Candidate>, String> {
    let output = Command::new("apt-cache")
        .args(["madison", "--", id])
        .output()
        .map_err(|err| format!("apt-cache: {err}"))?;
    if !output.status.success() {
        return Err(text_or_status(&output.stderr, output.status));
    }
    Ok(parse_apt_madison(&String::from_utf8_lossy(&output.stdout)))
}

fn dnf_candidates(id: &str) -> Result<Vec<Candidate>, String> {
    let output = Command::new("dnf")
        .args(["--quiet", "--showduplicates", "list", "--", id])
        .output()
        .map_err(|err| format!("dnf: {err}"))?;
    if !output.status.success() {
        return Err(text_or_status(&output.stderr, output.status));
    }
    Ok(parse_dnf_list(&String::from_utf8_lossy(&output.stdout)))
}

fn flatpak_candidates(repo: &RepoConfig, id: &str) -> Result<Vec<Candidate>, String> {
    let remote = repo.remote.as_deref().unwrap_or("flathub");
    let output = Command::new("flatpak")
        .args(["remote-info", "--log", remote, id])
        .output()
        .map_err(|err| format!("flatpak: {err}"))?;
    if !output.status.success() {
        return Err(text_or_status(&output.stderr, output.status));
    }
    Ok(parse_flatpak_log(&String::from_utf8_lossy(&output.stdout)))
}

fn text_or_status(stderr: &[u8], status: std::process::ExitStatus) -> String {
    let text = String::from_utf8_lossy(stderr);
    let first = text.lines().find(|line| !line.trim().is_empty());
    match first {
        Some(line) => line.trim().to_owned(),
        None => format!("polecenie zakończyło się kodem {status}"),
    }
}

// ── Parsery (czyste) ─────────────────────────────────────────────────────────

/// Parsuje nazwy plików z cache pacmana dla jednego pakietu.
pub fn parse_pacman_cache(id: &str, names: &[String], dir: &str) -> Vec<Candidate> {
    let prefix = format!("{id}-");
    let mut out = Vec::new();
    for name in names {
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        if !rest.contains(".pkg.tar") {
            continue;
        }
        let base = rest.split(".pkg.tar").next().unwrap_or(rest);
        // `<wersja>-<pkgrel>-<arch>` — wersja może zawierać myślniki.
        let parts: Vec<&str> = base.rsplitn(3, '-').collect();
        let Some(version) = parts.get(2) else {
            continue;
        };
        // Wersja zaczyna się od cyfry — odsiewa np. `firefox-debug-...`.
        if !version.starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        out.push(Candidate {
            version: (*version).to_owned(),
            reference: Path::new(dir).join(name).display().to_string(),
        });
    }
    out
}

/// `apt-cache madison`: `pakiet | wersja | repozytorium`.
pub fn parse_apt_madison(text: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut fields = line.split('|').map(str::trim);
        let _name = fields.next();
        let Some(version) = fields.next() else {
            continue;
        };
        if version.is_empty() {
            continue;
        }
        out.push(Candidate {
            version: version.to_owned(),
            reference: version.to_owned(),
        });
    }
    out
}

/// `dnf list --showduplicates`: `nazwa.arch  wersja  repo`.
pub fn parse_dnf_list(text: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("Last metadata") || line.starts_with('=') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(name) = fields.next() else {
            continue;
        };
        if !name.contains('.') {
            continue;
        }
        let Some(version) = fields.next() else {
            continue;
        };
        if version.starts_with('(') || version.eq_ignore_ascii_case("wersja") {
            continue;
        }
        out.push(Candidate {
            version: version.to_owned(),
            reference: version.to_owned(),
        });
    }
    out
}

/// `flatpak remote-info --log`: bloki z `Commit:` i `Subject:`.
pub fn parse_flatpak_log(text: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut pending = String::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Subject" | "Version" => {
                if !value.is_empty() {
                    pending = value.to_owned();
                }
            }
            "Commit" => {
                let version = if pending.is_empty() {
                    value.chars().take(10).collect()
                } else {
                    std::mem::take(&mut pending)
                };
                out.push(Candidate {
                    version,
                    reference: value.to_owned(),
                });
            }
            _ => {}
        }
    }
    out
}

/// Dzieli wynik `flatpak info --show-permissions` na sekcje `(nagłówek, wartości)`.
pub fn parse_permissions(text: &str) -> Vec<(String, Vec<String>)> {
    let mut sections: Vec<(String, Vec<String>)> = Vec::new();
    let mut current: Option<usize> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            sections.push((line.trim_matches(&['[', ']'][..]).to_owned(), Vec::new()));
            current = Some(sections.len() - 1);
        } else if let Some(index) = current {
            sections[index].1.push(line.to_owned());
        }
    }
    sections
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Commands, Enabled};

    fn repo(backend: BackendKind, installation: Option<&str>) -> RepoConfig {
        RepoConfig {
            id: "test".into(),
            name: "test".into(),
            backend,
            enabled: Enabled::Yes,
            remote: Some("flathub".into()),
            installation: installation.map(str::to_owned),
            probe: None,
            overrides: Commands::default(),
        }
    }

    #[test]
    fn pacman_cache_parses_version_and_path() {
        let names = vec![
            "firefox-121.0-1-x86_64.pkg.tar.zst".to_owned(),
            "firefox-120.0.1-1-x86_64.pkg.tar.zst".to_owned(),
            "firefox-1.0-rc1-2-x86_64.pkg.tar.zst".to_owned(),
            "firefox-debug-120.0-1-x86_64.pkg.tar.zst".to_owned(),
            "notfirefox-1.0-1-x86_64.pkg.tar.zst".to_owned(),
        ];
        let found = parse_pacman_cache("firefox", &names, "/cache");
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].version, "121.0");
        assert_eq!(found[1].version, "120.0.1");
        assert_eq!(found[2].version, "1.0-rc1");
        assert_eq!(
            found[0].reference,
            "/cache/firefox-121.0-1-x86_64.pkg.tar.zst"
        );
    }

    #[test]
    fn apt_madison_extracts_versions() {
        let text = "firefox | 121.0 | http://deb stable/main amd64 Packages\n\
                    firefox | 120.0 | http://deb stable/main amd64 Packages\n";
        let found = parse_apt_madison(text);
        let versions: Vec<&str> = found.iter().map(|c| c.version.as_str()).collect();
        assert_eq!(versions, ["121.0", "120.0"]);
    }

    #[test]
    fn dnf_list_skips_headers() {
        let text = "Last metadata expiration check: x\n\
                    firefox.x86_64  121.0-1.fc40  updates\n\
                    firefox.x86_64  120.0-1.fc40  updates\n";
        let found = parse_dnf_list(text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].version, "121.0-1.fc40");
    }

    #[test]
    fn flatpak_log_builds_candidates() {
        let text = "\
        ID: org.gnome.Calculator\n\
        Subject: 46.0\n\
        Commit: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n\
        \n\
        ID: org.gnome.Calculator\n\
        Subject: 45.1\n\
        Commit: bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n";
        let found = parse_flatpak_log(text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].version, "46.0");
        assert_eq!(found[0].reference.len(), 64);
        assert_eq!(found[1].version, "45.1");
    }

    #[test]
    fn permissions_are_grouped_by_section() {
        let text = "[Context]\nshared=network;ipc;\nsockets=x11;wayland;\n[Session Bus Policy]\ntalk=org.freedesktop.Flatpak\n";
        let sections = parse_permissions(text);
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].0, "Context");
        assert_eq!(sections[0].1.len(), 2);
        assert_eq!(sections[1].0, "Session Bus Policy");
    }

    #[test]
    fn operations_match_the_backend() {
        let candidate = Candidate {
            version: "120.0".into(),
            reference: "/cache/firefox-120.0-1-x86_64.pkg.tar.zst".into(),
        };
        let pacman = operation(&repo(BackendKind::Pacman, None), "firefox", &candidate).unwrap();
        assert_eq!(pacman.program, "pacman");
        assert_eq!(pacman.args[0], "-U");
        assert!(pacman.privileged);

        let apt = operation(
            &repo(BackendKind::Apt, None),
            "firefox",
            &Candidate {
                version: "120.0".into(),
                reference: "120.0".into(),
            },
        )
        .unwrap();
        assert_eq!(apt.program, "apt-get");
        assert!(apt.args.contains(&"firefox=120.0".to_owned()));

        let flatpak = operation(
            &repo(BackendKind::Flatpak, Some("user")),
            "org.gnome.Calculator",
            &Candidate {
                version: "45.1".into(),
                reference: "bbb".into(),
            },
        )
        .unwrap();
        assert_eq!(flatpak.program, "flatpak");
        assert!(flatpak.args.contains(&"--commit=bbb".to_owned()));
        assert!(flatpak.args.contains(&"--user".to_owned()));
        assert!(!flatpak.privileged);
    }
}
