//! Running FNIS ("Fores New Idles in Skyrim") for the user.
//!
//! Animation mods only work after FNIS's generator, `GenerateFNISforUsers.exe`, has built
//! behaviour files from every animation list in the Data folder. The generator is a
//! window of its own with cryptic options; this module drives it instead:
//!
//! * its options ("patches") come from `PatchListSE.txt` beside the exe, and the chosen
//!   ones go into `MyPatches.txt`, which the generator reads;
//! * `InstantExecute=1` makes it run without anyone pressing its buttons — its window
//!   only appears when it has warnings or errors to show;
//! * `RedirectFiles=<folder>` sends what it generates to a folder of ours rather than into
//!   Data, so the result can live in the Library as a mod like any other;
//! * afterwards its log says how many animations went in, and what went wrong.

use crate::game::Game;
use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

/// Library id and name of the mod holding what FNIS generated.
pub const OUTPUT_ID: &str = "fnis-output";
pub const OUTPUT_NAME: &str = "FNIS Output";

const EXE: &str = "GenerateFNISforUsers.exe";
const PATCH_LIST: &str = "PatchListSE.txt";
const MY_PATCHES: &str = "MyPatches.txt";

/// Where the generator lives once FNIS is in the game folder.
pub fn tool_dir(game: &Game) -> PathBuf {
    game.data_dir().join("tools").join("GenerateFNIS_for_Users")
}

pub fn installed(game: &Game) -> bool {
    tool_dir(game).join(EXE).is_file()
}

/// One of the generator's options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    pub id: String,
    pub title: String,
    pub detail: String,
    /// For a particular mod, rather than a general option.
    pub for_mod: bool,
    /// The mod it's for is installed (always true for general options).
    pub available: bool,
}

/// Plain-language names for the general options, by FNIS's own ids.
fn known(id: &str) -> Option<(&'static str, &'static str)> {
    Some(match id {
        "GENDER" => (
            "Separate male and female animations",
            "Lets animation mods give men and women different movements. Turn on if a mod you use asks for “gender specific animations”.",
        ),
        "SKELETON" => (
            "Fix arms with custom skeletons",
            "Stops arms bending the wrong way when you use a custom skeleton such as XPMSSE. Turn on if you have one installed.",
        ),
        "HKX_COMPAT" => (
            "Check animations are made for Special Edition",
            "Looks at every animation file and warns about ones made for old Skyrim, which crash the game. Takes longer; worth it after adding animation mods.",
        ),
        _ => return None,
    })
}

/// Reads the options out of FNIS's patch list. `exists` says whether a file (relative to
/// the tool folder) is there — how FNIS tells that the mod a patch is for is installed.
fn parse_patches(text: &str, exists: impl Fn(&str) -> bool) -> Vec<Patch> {
    let mut out: Vec<Patch> = Vec::new();
    // The first line is a header; lines starting with an apostrophe are comments.
    for line in text.trim_start_matches('\u{feff}').lines().skip(1) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('\'') {
            continue;
        }
        let f: Vec<&str> = line.split('#').collect();
        if f.len() < 5 {
            continue;
        }
        let (id, hidden, bones, text) = (f[0].trim(), f[1].trim(), f[2].trim(), f[4].trim());
        // Hidden entries and known skeletons (a bone count) aren't options. File
        // redirection is how this app runs FNIS anyway, so it isn't offered either.
        if hidden != "0" || bones != "0" || id == "FILE_REDIR" || text.contains("NOT AVAILABLE") || out.iter().any(|p| p.id == id) {
            continue;
        }
        let check = f.get(5).map(|s| s.trim()).unwrap_or_default();
        out.push(match known(id) {
            Some((title, detail)) => Patch { id: id.into(), title: title.into(), detail: detail.into(), for_mod: false, available: true },
            None => {
                // `* tktk1's "TK Dodge / Ultimate Combat" - www.nexusmods.com/…`
                let name = text.trim_start_matches('*').trim();
                let name = name.split(" - ").next().unwrap_or(name).trim();
                let available = check.is_empty() || exists(check);
                let detail = if available { "Turn on if you use this mod." } else { "Needs that mod installed first." };
                Patch { id: id.into(), title: name.into(), detail: detail.into(), for_mod: true, available }
            }
        });
    }
    out
}

/// The options this copy of FNIS offers.
pub fn patches(tool: &Path) -> Vec<Patch> {
    let text = fs::read(tool.join(PATCH_LIST)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    parse_patches(&text, |rel| {
        let mut p = tool.to_path_buf();
        for part in rel.split(['\\', '/']) {
            match part {
                "" | "." => {}
                ".." => {
                    p.pop();
                }
                part => p.push(part),
            }
        }
        p.exists()
    })
}

/// The options switched on the last time (FNIS's own `MyPatches.txt`).
pub fn chosen(tool: &Path) -> Vec<String> {
    fs::read_to_string(tool.join(MY_PATCHES))
        .map(|s| s.lines().map(|l| l.trim().trim_start_matches('\u{feff}').to_string()).filter(|l| !l.is_empty()).collect())
        .unwrap_or_default()
}

fn save_chosen(tool: &Path, ids: &[String]) -> Result<()> {
    let path = tool.join(MY_PATCHES);
    if ids.is_empty() {
        let _ = fs::remove_file(path);
        return Ok(());
    }
    fs::write(path, ids.join("\r\n") + "\r\n").context("Couldn't save the animation options")
}

/// What a run of the generator came to, read from its log.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Animations included, and the number of mods they came from.
    pub animations: u64,
    pub mods: u64,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

/// Picks the lines that matter out of FNIS's log: the totals, warnings and errors.
fn parse_log(log: &str) -> Option<Outcome> {
    let mut out = Outcome::default();
    let mut done = false;
    for line in log.lines().map(str::trim) {
        // " 1234 animations for 12 mods successfully included (character)" — and the
        // same again for creatures; the counts add up.
        if line.contains("successfully included") {
            let nums: Vec<u64> = line.split_whitespace().filter_map(|w| w.parse().ok()).collect();
            if let [animations, mods, ..] = nums[..] {
                out.animations += animations;
                out.mods = out.mods.max(mods);
                done = true;
            }
        } else if line.starts_with("ERROR(") || line.starts_with("FNIS ERROR") {
            out.errors.push(line.to_string());
        } else if let Some(w) = line.strip_prefix(">>Warning:") {
            out.warnings.push(w.trim().trim_end_matches("<<").trim().to_string());
        }
    }
    (done || !out.errors.is_empty()).then_some(out)
}

/// Runs the generator and waits for it. What it generates ends up in `output` (laid out
/// like the Data folder), replacing whatever an earlier run left there.
#[cfg(windows)]
pub fn run(game: &Game, output: &Path, patch_ids: &[String]) -> Result<Outcome> {
    use std::os::windows::process::CommandExt;
    let tool = tool_dir(game);
    let exe = tool.join(EXE);
    if !exe.is_file() {
        bail!("FNIS isn't in the game folder. Make sure it's turned on in the Library.");
    }
    save_chosen(&tool, patch_ids)?;

    // Generate into a fresh folder and swap it in only when the run worked, so a failed
    // run never leaves half a set of behaviour files behind.
    let fresh = output.with_extension("new");
    let _ = fs::remove_dir_all(&fresh);
    fs::create_dir_all(&fresh)?;
    let log = tool.join("temporary_logs").join("GenerateFNIS_LogFile.txt");
    let _ = fs::remove_file(&log);

    let status = std::process::Command::new(&exe)
        .current_dir(&tool)
        // FNIS reads its command line itself and wants the path in quotes, as written here.
        .raw_arg(format!("RedirectFiles=\"{}\" InstantExecute=1", fresh.display()))
        .status()
        .context("Couldn't start FNIS")?;

    let text = fs::read(&log).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let outcome = parse_log(&text);
    let generated = walkdir::WalkDir::new(&fresh).into_iter().flatten().any(|e| e.file_type().is_file());
    match outcome {
        Some(o) if o.errors.is_empty() && generated => {
            let _ = fs::remove_dir_all(output);
            fs::rename(&fresh, output).context("Couldn't store what FNIS generated")?;
            Ok(o)
        }
        other => {
            let _ = fs::remove_dir_all(&fresh);
            match other.and_then(|o| o.errors.into_iter().next()) {
                Some(e) => bail!("FNIS stopped with an error: {e}"),
                None if !status.success() => bail!("FNIS stopped before finishing ({status})."),
                None => bail!("FNIS finished without generating anything."),
            }
        }
    }
}

/// FNIS is a Windows program; elsewhere it has to be run by hand through Proton.
#[cfg(not(windows))]
pub fn run(_game: &Game, _output: &Path, _patch_ids: &[String]) -> Result<Outcome> {
    bail!("Running FNIS from here only works on Windows.")
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "\u{feff}<!-- FNIS template 7.6   18-02-2020 PatchListSE                      *** -->
'<patchid>#<1:hidden 2:hi.+initialize>#<num_bones>#<required_behaviors_pattern>#<text for patch>#<optional_file_path_for_mod-install_check>#<CTD_contribution>
GENDER#0#0##\"GENDER Specific Animations\" - see FNIS Description > \"Patches\"
SKELETON#0#0##\"SKELETON Arm Fix\" - see FNIS Description > \"Patches\"
HKX_COMPAT#0#0##\"HKX File Compatibility Check Skyrim/SSE\" - see FNIS Description > \"Patches\"
FILE_REDIR#0#0##\"File Redirection (Vortex/MO profiles support)\" - see FNIS Description > \"Patches\"
'
tktk1_1#0#0#d0080#* tktk1's \"TK Dodge / Ultimate Combat\" - www.nexusmods.com/skyrimspecialedition/mods/15309#..\\..\\meshes\\AnimationCheckTKmodswithFNIS.txt#76#
PCEA#0#0##* xp32's \"PC Exclusive Animation Path\" (PCEA) - Mod NOT AVAILABLE for SSE!##
dserv_1#0#0#19001#* DServant's \"Archery Gameplay Overhaul SE\" - http://www.nexusmods.com/.../mods/24296#..\\..\\DSerArcheryGameplayOverhaul.esp#26#
'ssg_1#0#0#10000#* superseriousguys's \"Super Serious Crossbows\" - Mod NOT AVAILABLE for SSE!##
PSCD#1#0#10090#Proper Spell Cast Direction (ini)  - www.nexusmods.com/skyrim/mods/68794##0#
DD#2#0#10000#Devious Devices - LL##0#
'
Default#0#99#85408#default female and male skeleton
XPMS2HDT#0#115#86848#* Groovtama's \"XPMS Extended with HDT\" - http://www.nexusmods.com/skyrimspecialedition/mods/1988
";

    #[test]
    fn reads_the_options() {
        let p = parse_patches(LIST, |rel| rel.ends_with("DSerArcheryGameplayOverhaul.esp"));
        let ids: Vec<&str> = p.iter().map(|p| p.id.as_str()).collect();
        // Hidden ones, skeletons, redirection and mods that don't exist for SE are left out.
        assert_eq!(ids, ["GENDER", "SKELETON", "HKX_COMPAT", "tktk1_1", "dserv_1"]);
        assert_eq!(p[1].title, "Fix arms with custom skeletons");
        assert!(!p[1].for_mod && p[1].available);
        assert_eq!(p[3].title, "tktk1's \"TK Dodge / Ultimate Combat\"");
        assert!(p[3].for_mod && !p[3].available);
        assert!(p[4].available);
    }

    #[test]
    fn reads_the_log() {
        let log = " 0 Start Debug\nFNIS Behavior V7.6   12/12/2026 5:16:55 PM\nReading FNISBase V7.6 ...\n\
            >>Warning: Bad installation. Generator not run from <Skyrim>\\Data\\Tools\\GenerateFNIS_for_Users<<\n\
            Creature Pack not installed\n\n 2103 animations for 14 mods successfully included (character)\n\
             312 animations for 3 mods and 12 creatures successfully included.\n ChAnims: 0  CTD:0.0%\n";
        let o = parse_log(log).unwrap();
        assert_eq!((o.animations, o.mods), (2415, 14));
        assert_eq!(o.warnings.len(), 1);
        assert!(o.warnings[0].starts_with("Bad installation"));
        assert!(o.errors.is_empty());

        let failed = parse_log("Reading XYZ ...\nERROR(2012): Could not find file abc.hkx\n").unwrap();
        assert_eq!(failed.errors, ["ERROR(2012): Could not find file abc.hkx"]);
        // A log that never got to the totals is no result at all.
        assert_eq!(parse_log("FNIS Behavior V7.6\nReading FNISBase\n"), None);
    }

    /// Runs the real generator against an installed game, into a throwaway folder:
    /// `FNIS_GAME=<Skyrim folder> cargo test -- --ignored real_run --nocapture`.
    #[test]
    #[ignore]
    fn real_run() {
        let game = Game::from_root(std::env::var("FNIS_GAME").unwrap()).expect("game folder");
        assert!(installed(&game));
        // A path with a space in it, like the app's own data folder.
        let out = std::env::temp_dir().join("smm fnis test").join(OUTPUT_ID);
        let _ = fs::remove_dir_all(out.parent().unwrap());
        fs::create_dir_all(out.parent().unwrap()).unwrap();
        let o = run(&game, &out, &[]).unwrap();
        println!("{o:?}");
        assert!(out.join("meshes").is_dir(), "nothing generated in {}", out.display());
        assert!(!out.with_extension("new").exists());
        // A second run replaces the first cleanly.
        run(&game, &out, &[]).unwrap();
        assert!(out.join("meshes").is_dir());
        let _ = fs::remove_dir_all(out.parent().unwrap());
    }

    /// The log from a real run, kept outside the repo:
    /// `FNIS_LOG=… cargo test -- --ignored real_log --nocapture`.
    #[test]
    #[ignore]
    fn real_log() {
        let text = fs::read(std::env::var("FNIS_LOG").unwrap()).unwrap();
        let o = parse_log(&String::from_utf8_lossy(&text)).unwrap();
        println!("{o:?}");
        assert!(o.errors.is_empty());
        assert!(o.mods >= 1);
    }
}
