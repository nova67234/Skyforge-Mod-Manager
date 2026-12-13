//! Finding the script extender (SKSE) that fits the installed game.
//!
//! Every SKSE build works with exactly one version of SkyrimSE.exe, and says which in the
//! name of the DLL it ships (`skse64_1_6_1170.dll`). The SKSE site lists the current
//! builds — some as downloads, the newest only as a pointer to Nexus Mods — and keeps
//! every older one in an archive folder. Whatever gets downloaded is checked against the
//! game before it's installed, so a build for another version never lands in the Library.

use crate::archive;
use anyhow::{Context, Result, bail};
use std::path::Path;

pub const SITE_URL: &str = "https://skse.silverlock.org/";
/// The Files tab of SKSE's page on Nexus Mods.
pub const NEXUS_FILES_URL: &str = "https://www.nexusmods.com/skyrimspecialedition/mods/30379?tab=files";
const ARCHIVE_URL: &str = "https://skse.silverlock.org/download/archive/";

/// The last build made for each older game version, as kept in the site's archive:
/// (game version, SKSE version, file name). Read off the DLLs inside each archive.
const ARCHIVED: &[(&str, &str, &str)] = &[
    ("1.5.3", "2.0.4", "skse64_2_00_04.7z"),
    ("1.5.23", "2.0.6", "skse64_2_00_06.7z"),
    ("1.5.39", "2.0.7", "skse64_2_00_07.7z"),
    ("1.5.50", "2.0.8", "skse64_2_00_08.7z"),
    ("1.5.53", "2.0.10", "skse64_2_00_10.7z"),
    ("1.5.62", "2.0.12", "skse64_2_00_12.7z"),
    ("1.5.73", "2.0.15", "skse64_2_00_15.7z"),
    ("1.5.80", "2.0.16", "skse64_2_00_16.7z"),
    ("1.5.97", "2.0.20", "skse64_2_00_20.7z"),
    ("1.6.317", "2.1.0", "skse64_2_01_00.7z"),
    ("1.6.318", "2.1.2", "skse64_2_01_02.7z"),
    ("1.6.323", "2.1.3", "skse64_2_01_03.7z"),
    ("1.6.342", "2.1.4", "skse64_2_01_04.7z"),
    ("1.6.353", "2.1.5", "skse64_2_01_05.7z"),
    ("1.6.629", "2.2.0", "skse64_2_02_00.7z"),
    ("1.6.640", "2.2.3", "skse64_2_02_03.7z"),
    ("1.6.659", "2.2.3", "skse64_2_02_03_gog.7z"),
    ("1.6.1130", "2.2.5", "skse64_2_02_05.7z"),
    ("1.6.1170", "2.2.6", "skse64_2_02_06.7z"),
    ("1.6.1179", "2.2.6", "skse64_2_02_06_gog.7z"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A 7z archive that can be fetched as is.
    Direct(String),
    /// Only on SKSE's Nexus Mods page.
    Nexus,
}

/// One SKSE build and the game version it's for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    /// SKSE's own version, "2.2.6".
    pub version: String,
    /// The game version it runs with, "1.6.1170".
    pub game: String,
    pub source: Source,
}

/// "1.6.1170.0" → (1, 6, 1170): the part of the game's version SKSE builds are tied to.
pub fn game_triple(version: &str) -> Option<(u32, u32, u32)> {
    let mut parts = version.split('.').map(|p| p.trim().parse::<u32>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

/// "1.6.1170.0" → "1.6.1170", for showing to the user.
pub fn short_version(version: &str) -> String {
    match game_triple(version) {
        Some((a, b, c)) => format!("{a}.{b}.{c}"),
        None => version.to_string(),
    }
}

/// The current builds listed on the SKSE site's front page. Each is a line like
/// `Current Anniversary Edition build 2.2.6 (game version 1.6.1170): <a href="…">`.
pub fn parse_site(html: &str) -> Vec<Build> {
    const BUILD: &str = " build ";
    const GAME: &str = "(game version ";
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(at) = rest.find(GAME) {
        let before = &rest[..at];
        let after = &rest[at + GAME.len()..];
        rest = after;
        let Some(version) = before.rfind(BUILD).map(|i| before[i + BUILD.len()..].trim()) else { continue };
        let Some(game) = after.split(')').next().map(str::trim) else { continue };
        if game_triple(game).is_none() || !version.chars().all(|c| c.is_ascii_digit() || c == '.') || version.is_empty() {
            continue;
        }
        // The link belongs to this line: stop at the end of its paragraph.
        let line = after.split("</p>").next().unwrap_or(after);
        let Some(href) = line.split("href=\"").nth(1).and_then(|s| s.split('"').next()) else { continue };
        let file = href.rsplit('/').next().unwrap_or_default().to_ascii_lowercase();
        let source = if href.contains("nexusmods.com") {
            Source::Nexus
        } else if file.starts_with("skse64_") && file.ends_with(".7z") && href.starts_with("https://skse.silverlock.org/") {
            Source::Direct(href.to_string())
        } else {
            // Skyrim VR and the like: not this game.
            continue;
        };
        out.push(Build { version: version.to_string(), game: game.to_string(), source });
    }
    out
}

/// The build for this game version: one the site lists now, else one from its archive.
pub fn build_for(game_version: &str, site: &[Build]) -> Option<Build> {
    let want = game_triple(game_version)?;
    site.iter().find(|b| game_triple(&b.game) == Some(want)).cloned().or_else(|| {
        ARCHIVED.iter().find(|(game, _, _)| game_triple(game) == Some(want)).map(|(game, version, file)| Build {
            version: version.to_string(),
            game: game.to_string(),
            source: Source::Direct(format!("{ARCHIVE_URL}{file}")),
        })
    })
}

/// Game versions the SKSE in this archive runs with, from the names of its DLLs
/// (`skse64_1_6_1170.dll` → "1.6.1170").
pub fn archive_games(names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let file = name.rsplit(['/', '\\']).next().unwrap_or_default().to_ascii_lowercase();
        let Some(v) = file.strip_prefix("skse64_").and_then(|s| s.strip_suffix(".dll")) else { continue };
        let parts: Vec<&str> = v.split('_').collect();
        if parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
            let v = parts.join(".");
            if !out.contains(&v) {
                out.push(v);
            }
        }
    }
    out
}

/// Makes sure a downloaded SKSE archive is the one for this game version.
pub fn check_archive(path: &Path, game_version: &str) -> Result<()> {
    let names = archive::list(path).context("Couldn't read the SKSE download")?;
    check_names(&names, game_version)
}

fn check_names(names: &[String], game_version: &str) -> Result<()> {
    let want = game_triple(game_version).context("Couldn't read the game's version")?;
    let games = archive_games(names);
    if games.is_empty() {
        bail!("That download isn't SKSE for Skyrim Special Edition, so it wasn't installed.");
    }
    if games.iter().any(|g| game_triple(g) == Some(want)) {
        return Ok(());
    }
    bail!(
        "That SKSE is for game version {}, but yours is {} — it wasn't installed.",
        games.join(" / "),
        short_version(game_version)
    )
}

/// Reads the SKSE site's front page. Failing just means falling back on the archive list.
pub fn fetch_site(http: &reqwest::blocking::Client) -> Result<Vec<Build>> {
    let resp = http.get(SITE_URL).send().context("Couldn't reach the SKSE site")?;
    if !resp.status().is_success() {
        bail!("The SKSE site returned {}", resp.status());
    }
    Ok(parse_site(&resp.text()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"
      <p class="topic"><b>Downloads</b></p>
      <p>Current Anniversary Edition build 2.3.1 (game version 1.7.104):
         <a href="https://www.nexusmods.com/skyrimspecialedition/mods/30379?tab=files">Nexus</a>
      </p>
	  <p>Current GOG Anniversary Edition build 2.2.6 (game version 1.6.1179):
         <a href="https://skse.silverlock.org/beta/skse64_2_02_06_gog.7z">Download 7z File</a>
      </p>
      <p>Current Special Edition build 2.0.20 (game version 1.5.97):
         <a href="https://skse.silverlock.org/beta/skse64_2_00_20.7z">Download 7z File</a> - you probably want the AE build above
      </p>
      <p>Current classic build 1.7.3: <a href="http://store.steampowered.com/app/365720/">Install via steam</a> -
         <a href="https://skse.silverlock.org/beta/skse_1_07_03.7z">7z archive</a>
      </p>
      <p>Current VR build 2.0.12 (game version 1.4.15):
         <a href="https://skse.silverlock.org/beta/sksevr_2_00_12.7z">Download 7z File</a>
      </p>"#;

    #[test]
    fn reads_the_site() {
        let builds = parse_site(PAGE);
        assert_eq!(builds.len(), 3);
        assert_eq!(builds[0], Build { version: "2.3.1".into(), game: "1.7.104".into(), source: Source::Nexus });
        assert_eq!(builds[1].source, Source::Direct("https://skse.silverlock.org/beta/skse64_2_02_06_gog.7z".into()));
        assert_eq!(builds[2].game, "1.5.97");
    }

    #[test]
    fn picks_the_build_for_the_game() {
        let site = parse_site(PAGE);
        assert_eq!(build_for("1.7.104.0", &site).unwrap().source, Source::Nexus);
        assert_eq!(build_for("1.5.97.0", &site).unwrap().version, "2.0.20");
        // Not on the front page any more, but in the archive.
        let old = build_for("1.6.1170.0", &site).unwrap();
        assert_eq!(old.version, "2.2.6");
        assert_eq!(old.source, Source::Direct("https://skse.silverlock.org/download/archive/skse64_2_02_06.7z".into()));
        assert_eq!(build_for("1.6.640.0", &[]).unwrap().version, "2.2.3");
        // A game update SKSE hasn't caught up with.
        assert_eq!(build_for("1.8.12.0", &site), None);
    }

    #[test]
    fn checks_what_is_in_the_archive() {
        let names: Vec<String> = ["skse64_2_02_06/", "skse64_2_02_06/skse64_1_6_1170.dll", "skse64_2_02_06/skse64_loader.exe", "skse64_2_02_06/skse64_steam_loader.dll"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(archive_games(&names), vec!["1.6.1170".to_string()]);
        assert!(check_names(&names, "1.6.1170.0").is_ok());
        let wrong = check_names(&names, "1.7.104.0").unwrap_err().to_string();
        assert!(wrong.contains("1.6.1170") && wrong.contains("1.7.104"), "{wrong}");
        assert!(check_names(&["readme.txt".to_string()], "1.6.1170.0").is_err());
    }

    /// Hits the live site; run with `cargo test -- --ignored live_skse`.
    #[test]
    #[ignore]
    fn live_skse() {
        let http = reqwest::blocking::Client::builder().user_agent("SkyrimModManager").build().unwrap();
        let site = fetch_site(&http).unwrap();
        assert!(!site.is_empty());
        let Source::Direct(url) = build_for("1.6.1170.0", &site).unwrap().source else { panic!("expected a direct download") };
        let dest = std::env::temp_dir().join("smm-live-skse.7z");
        std::fs::write(&dest, http.get(url).send().unwrap().bytes().unwrap()).unwrap();
        assert!(check_archive(&dest, "1.6.1170.0").is_ok());
        assert!(check_archive(&dest, "1.5.97.0").is_err());
        // And it installs as a mod that puts the loader next to the game.
        let root = std::env::temp_dir().join("smm-live-skse");
        let _ = std::fs::remove_dir_all(&root);
        for sub in ["mods", "staging"] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        let paths = crate::mods::Paths { root: root.clone() };
        let progress = crate::nexus::Progress::default();
        let prepared = crate::mods::prepare(&paths, &dest, Some(&progress)).unwrap();
        // The 7z unpack reported its progress all the way.
        assert!(progress.fraction().is_some_and(|f| f >= 1.0), "{:?}", progress.fraction());
        let installed = crate::mods::finish(&paths, prepared, None).unwrap();
        assert!(installed.root_files.iter().any(|f| f == "skse64_loader.exe"), "{:?}", installed.root_files);
        assert!(installed.root_files.iter().any(|f| f == "skse64_1_6_1170.dll"));
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_file(dest);
    }
}
