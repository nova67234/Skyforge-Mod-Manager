//! Mods that ask questions while they install ("FOMOD" installers).
//!
//! Such an archive carries `fomod/ModuleConfig.xml`: pages of options ("which body?",
//! "which patches?"), each option naming the files and folders it brings, plus rules that
//! add files depending on what was picked or on what else is installed. This module reads
//! that file, works out which options are on offer at each point, and turns a finished
//! set of answers into the list of files to install.

use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// What the installer can ask about the game: which plugins are there, and its version.
#[derive(Clone, Debug, Default)]
pub struct Env {
    /// Plugin file name, lowercase → whether it's switched on.
    pub plugins: HashMap<String, bool>,
    /// "1.6.1170.0"
    pub game_version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Cond {
    All(Vec<Cond>),
    Any(Vec<Cond>),
    Flag { name: String, value: String },
    /// A plugin's state: "active", "inactive" or "missing".
    File { file: String, state: String },
    GameVersion(String),
    /// Things that only made sense for other mod managers.
    Always,
}

/// A file or folder to copy out of the archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileItem {
    pub source: String,
    /// Where it goes, relative to Data. `None` means the same path as `source`.
    pub destination: Option<String>,
    pub folder: bool,
    /// Higher goes in later, so it wins when two items land on the same file.
    pub priority: i64,
    always: bool,
    if_usable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptType {
    /// Always installed; can't be switched off.
    Required,
    /// On unless the user says otherwise.
    Recommended,
    Optional,
    /// Allowed, though the mod advises against it here.
    CouldBeUsable,
    /// Can't be picked (something it depends on is missing).
    NotUsable,
}

#[derive(Clone, Debug)]
enum TypeSpec {
    Fixed(OptType),
    Depends { default: OptType, patterns: Vec<(Cond, OptType)> },
}

#[derive(Clone, Debug)]
pub struct Opt {
    pub name: String,
    pub description: String,
    /// Picture for this option, as a path inside the archive.
    pub image: Option<String>,
    files: Vec<FileItem>,
    flags: Vec<(String, String)>,
    kind: TypeSpec,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKind {
    ExactlyOne,
    AtMostOne,
    AtLeastOne,
    All,
    Any,
}

impl GroupKind {
    /// One choice at a time (radio buttons) rather than any number (checkboxes).
    pub fn single(self) -> bool {
        matches!(self, GroupKind::ExactlyOne | GroupKind::AtMostOne)
    }
    pub fn hint(self) -> &'static str {
        match self {
            GroupKind::ExactlyOne => "Pick one",
            GroupKind::AtMostOne => "Pick one, or none",
            GroupKind::AtLeastOne => "Pick at least one",
            GroupKind::All => "All of these are installed",
            GroupKind::Any => "Pick any",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Group {
    pub name: String,
    pub kind: GroupKind,
    pub options: Vec<Opt>,
}

#[derive(Clone, Debug)]
pub struct Step {
    pub name: String,
    visible: Option<Cond>,
    pub groups: Vec<Group>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub name: String,
    required: Vec<FileItem>,
    pub steps: Vec<Step>,
    conditional: Vec<(Cond, Vec<FileItem>)>,
}

/// The user's answers: for each step, each group, whether each option is picked. A step
/// is `None` until it has been shown (its defaults depend on earlier answers).
#[derive(Clone, Debug, Default)]
pub struct Choices {
    steps: Vec<Option<Vec<Vec<bool>>>>,
}

impl Choices {
    pub fn picked(&self, step: usize, group: usize, option: usize) -> bool {
        self.steps.get(step).and_then(|s| s.as_ref()).is_some_and(|s| s[group][option])
    }
}

// ---------------------------------------------------------------------------
// Reading ModuleConfig.xml
// ---------------------------------------------------------------------------

/// Finds the installer in an extracted archive: the folder holding `fomod`, and the
/// config file inside it. Names are matched whatever their case.
pub fn find(extracted: &Path) -> Option<(PathBuf, PathBuf)> {
    for entry in WalkDir::new(extracted).max_depth(3).into_iter().flatten() {
        if entry.file_type().is_dir() && entry.file_name().to_string_lossy().eq_ignore_ascii_case("fomod") {
            let config = fs::read_dir(entry.path()).ok()?.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case("ModuleConfig.xml"));
            if let Some(config) = config {
                return Some((entry.path().parent()?.to_path_buf(), config.path()));
            }
        }
    }
    None
}

/// Reads a config file, which may be UTF-8 or UTF-16 (the tools that write them vary).
pub fn load(path: &Path) -> Result<Config> {
    let bytes = fs::read(path).context("Couldn't read the mod's installer")?;
    Config::parse(&decode(&bytes))
}

fn decode(bytes: &[u8]) -> String {
    let utf16 = |le: bool, b: &[u8]| {
        let units: Vec<u16> = b.chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(true, rest),
        [0xFE, 0xFF, rest @ ..] => utf16(false, rest),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        // No byte-order mark, but "<" followed by a zero byte gives UTF-16 away.
        [b'<', 0, ..] => utf16(true, bytes),
        [0, b'<', ..] => utf16(false, bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

type Node<'a> = roxmltree::Node<'a, 'a>;

fn children<'a>(n: Node<'a>, name: &'a str) -> impl Iterator<Item = Node<'a>> {
    n.children().filter(move |c| c.is_element() && c.tag_name().name().eq_ignore_ascii_case(name))
}

fn child<'a>(n: Node<'a>, name: &'a str) -> Option<Node<'a>> {
    children(n, name).next()
}

fn attr(n: Node, name: &str) -> String {
    n.attribute(name).unwrap_or_default().trim().to_string()
}

/// Lists default to alphabetical order unless the file says to keep its own.
fn ordered<T>(n: Node, mut items: Vec<T>, name: impl Fn(&T) -> &str) -> Vec<T> {
    match n.attribute("order").unwrap_or("Ascending").to_ascii_lowercase().as_str() {
        "explicit" => {}
        "descending" => items.sort_by(|a, b| name(b).to_lowercase().cmp(&name(a).to_lowercase())),
        _ => items.sort_by(|a, b| name(a).to_lowercase().cmp(&name(b).to_lowercase())),
    }
    items
}

/// Descriptions are plain text, but authors paste in line-break tags and the like.
fn clean_text(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        match rest[i..].find('>') {
            Some(j) => {
                let tag = rest[i + 1..i + j].trim().trim_end_matches('/').trim().to_ascii_lowercase();
                if tag == "br" || tag == "p" || tag == "/p" {
                    out.push('\n');
                }
                rest = &rest[i + j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    let lines: Vec<&str> = out.lines().map(str::trim).collect();
    let mut text = String::new();
    let mut blank = 0;
    for l in lines {
        blank = if l.is_empty() { blank + 1 } else { 0 };
        if blank <= 1 {
            text.push_str(l);
            text.push('\n');
        }
    }
    text.trim().to_string()
}

fn parse_cond(n: Node) -> Cond {
    let mut parts = Vec::new();
    for c in n.children().filter(|c| c.is_element()) {
        parts.push(match c.tag_name().name().to_ascii_lowercase().as_str() {
            "flagdependency" => Cond::Flag { name: attr(c, "flag"), value: attr(c, "value") },
            "filedependency" => Cond::File { file: attr(c, "file").to_ascii_lowercase(), state: attr(c, "state").to_ascii_lowercase() },
            "gamedependency" => Cond::GameVersion(attr(c, "version")),
            "dependencies" => parse_cond(c),
            _ => Cond::Always,
        });
    }
    if n.attribute("operator").is_some_and(|o| o.eq_ignore_ascii_case("or")) { Cond::Any(parts) } else { Cond::All(parts) }
}

fn parse_files(n: Option<Node>) -> Vec<FileItem> {
    let Some(n) = n else { return Vec::new() };
    n.children()
        .filter(|c| c.is_element())
        .filter_map(|c| {
            let folder = match c.tag_name().name().to_ascii_lowercase().as_str() {
                "folder" => true,
                "file" => false,
                _ => return None,
            };
            let flag = |name: &str| c.attribute(name).is_some_and(|v| v.eq_ignore_ascii_case("true"));
            Some(FileItem {
                source: attr(c, "source"),
                destination: c.attribute("destination").map(|d| d.trim().to_string()),
                folder,
                priority: c.attribute("priority").and_then(|p| p.trim().parse().ok()).unwrap_or(0),
                always: flag("alwaysInstall"),
                if_usable: flag("installIfUsable"),
            })
        })
        .collect()
}

fn opt_type(name: &str) -> OptType {
    match name.to_ascii_lowercase().as_str() {
        "required" => OptType::Required,
        "recommended" => OptType::Recommended,
        "couldbeusable" => OptType::CouldBeUsable,
        "notusable" => OptType::NotUsable,
        _ => OptType::Optional,
    }
}

fn parse_type(n: Option<Node>) -> TypeSpec {
    let Some(n) = n else { return TypeSpec::Fixed(OptType::Optional) };
    if let Some(t) = child(n, "type") {
        return TypeSpec::Fixed(opt_type(&attr(t, "name")));
    }
    let Some(dep) = child(n, "dependencyType") else { return TypeSpec::Fixed(OptType::Optional) };
    let default = child(dep, "defaultType").map(|t| opt_type(&attr(t, "name"))).unwrap_or(OptType::Optional);
    let patterns = child(dep, "patterns")
        .map(|ps| {
            children(ps, "pattern")
                .filter_map(|p| Some((parse_cond(child(p, "dependencies")?), opt_type(&attr(child(p, "type")?, "name")))))
                .collect()
        })
        .unwrap_or_default();
    TypeSpec::Depends { default, patterns }
}

fn parse_option(n: Node) -> Opt {
    Opt {
        name: attr(n, "name"),
        description: child(n, "description").and_then(|d| d.text()).map(clean_text).unwrap_or_default(),
        image: child(n, "image").map(|i| attr(i, "path")).filter(|p| !p.is_empty()),
        files: parse_files(child(n, "files")),
        flags: child(n, "conditionFlags")
            .map(|f| children(f, "flag").map(|f| (attr(f, "name"), f.text().unwrap_or_default().trim().to_string())).collect())
            .unwrap_or_default(),
        kind: parse_type(child(n, "typeDescriptor")),
    }
}

fn parse_group(n: Node) -> Group {
    let kind = match attr(n, "type").to_ascii_lowercase().as_str() {
        "selectexactlyone" => GroupKind::ExactlyOne,
        "selectatmostone" => GroupKind::AtMostOne,
        "selectatleastone" => GroupKind::AtLeastOne,
        "selectall" => GroupKind::All,
        _ => GroupKind::Any,
    };
    let options = child(n, "plugins").map(|ps| ordered(ps, children(ps, "plugin").map(parse_option).collect(), |o: &Opt| &o.name)).unwrap_or_default();
    Group { name: attr(n, "name"), kind, options }
}

fn parse_step(n: Node) -> Step {
    let groups = child(n, "optionalFileGroups")
        .map(|gs| ordered(gs, children(gs, "group").map(parse_group).collect(), |g: &Group| &g.name))
        .unwrap_or_default();
    Step { name: attr(n, "name"), visible: child(n, "visible").map(parse_cond), groups }
}

impl Config {
    pub fn parse(xml: &str) -> Result<Self> {
        let xml = xml.trim_start_matches('\u{feff}');
        let options = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
        let doc = roxmltree::Document::parse_with_options(xml, options).context("The mod's installer file is damaged")?;
        let root = doc.root_element();
        if !root.tag_name().name().eq_ignore_ascii_case("config") {
            bail!("The mod's installer file isn't one this app understands");
        }
        let steps = child(root, "installSteps")
            .map(|ss| ordered(ss, children(ss, "installStep").map(parse_step).collect(), |s: &Step| &s.name))
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.groups.iter().any(|g| !g.options.is_empty()))
            .collect();
        let conditional = child(root, "conditionalFileInstalls")
            .and_then(|c| child(c, "patterns"))
            .map(|ps| {
                children(ps, "pattern")
                    .map(|p| (child(p, "dependencies").map(parse_cond).unwrap_or(Cond::Always), parse_files(child(p, "files"))))
                    .collect()
            })
            .unwrap_or_default();
        Ok(Config {
            name: child(root, "moduleName").and_then(|n| n.text()).unwrap_or_default().trim().to_string(),
            required: parse_files(child(root, "requiredInstallFiles")),
            steps,
            conditional,
        })
    }

    // -----------------------------------------------------------------------
    // Working through the questions
    // -----------------------------------------------------------------------

    /// Flags set by what's picked in the steps before `upto` that were actually shown.
    fn flags(&self, choices: &Choices, env: &Env, upto: usize) -> HashMap<String, String> {
        let mut flags = HashMap::new();
        for (si, step) in self.steps.iter().enumerate().take(upto) {
            if step.visible.as_ref().is_some_and(|c| !eval(c, &flags, env)) {
                continue;
            }
            for (gi, group) in step.groups.iter().enumerate() {
                for (oi, opt) in group.options.iter().enumerate() {
                    if choices.picked(si, gi, oi) {
                        flags.extend(opt.flags.iter().cloned());
                    }
                }
            }
        }
        flags
    }

    /// Whether this step applies, given the answers so far.
    pub fn step_visible(&self, step: usize, choices: &Choices, env: &Env) -> bool {
        match &self.steps[step].visible {
            Some(c) => eval(c, &self.flags(choices, env, step), env),
            None => true,
        }
    }

    /// The first step to show at or after `from`.
    pub fn next_step(&self, from: usize, choices: &Choices, env: &Env) -> Option<usize> {
        (from..self.steps.len()).find(|&s| self.step_visible(s, choices, env))
    }

    pub fn option_type(&self, step: usize, group: usize, option: usize, choices: &Choices, env: &Env) -> OptType {
        self.type_with(&self.steps[step].groups[group].options[option], &self.flags(choices, env, step), env)
    }

    fn type_with(&self, opt: &Opt, flags: &HashMap<String, String>, env: &Env) -> OptType {
        match &opt.kind {
            TypeSpec::Fixed(t) => *t,
            TypeSpec::Depends { default, patterns } => patterns.iter().find(|(c, _)| eval(c, flags, env)).map_or(*default, |(_, t)| *t),
        }
    }

    /// Gets a step ready to show: fills in its defaults the first time, and afterwards
    /// brings earlier answers back in line with what's allowed now (an earlier page may
    /// have been changed since).
    pub fn prepare_step(&self, step: usize, choices: &mut Choices, env: &Env) {
        if choices.steps.len() < self.steps.len() {
            choices.steps.resize(self.steps.len(), None);
        }
        let flags = self.flags(choices, env, step);
        let fresh = choices.steps[step].is_none();
        let mut picks = choices.steps[step].take().unwrap_or_default();
        picks.resize(self.steps[step].groups.len(), Vec::new());
        for (gi, group) in self.steps[step].groups.iter().enumerate() {
            let types: Vec<OptType> = group.options.iter().map(|o| self.type_with(o, &flags, env)).collect();
            let pick = &mut picks[gi];
            pick.resize(group.options.len(), false);
            if fresh {
                for (oi, t) in types.iter().enumerate() {
                    pick[oi] = matches!(t, OptType::Required | OptType::Recommended);
                }
            }
            for (oi, t) in types.iter().enumerate() {
                match t {
                    OptType::Required => pick[oi] = true,
                    OptType::NotUsable => pick[oi] = false,
                    _ => {}
                }
            }
            let usable = |oi: usize| types[oi] != OptType::NotUsable;
            match group.kind {
                GroupKind::All => {
                    for (oi, p) in pick.iter_mut().enumerate() {
                        *p = usable(oi);
                    }
                }
                GroupKind::ExactlyOne | GroupKind::AtMostOne => {
                    // Keep one: a required option beats whatever else is picked.
                    let keep = (0..pick.len()).find(|&oi| pick[oi] && types[oi] == OptType::Required).or_else(|| pick.iter().position(|p| *p));
                    pick.fill(false);
                    let keep = keep.or_else(|| (group.kind == GroupKind::ExactlyOne).then(|| (0..pick.len()).find(|&oi| usable(oi))).flatten());
                    if let Some(k) = keep {
                        pick[k] = true;
                    }
                }
                GroupKind::AtLeastOne => {
                    if fresh
                        && !pick.iter().any(|p| *p)
                        && let Some(first) = (0..pick.len()).find(|&oi| usable(oi))
                    {
                        pick[first] = true;
                    }
                }
                GroupKind::Any => {}
            }
        }
        choices.steps[step] = Some(picks);
    }

    /// Whether the user may change this option at all.
    pub fn can_change(&self, step: usize, group: usize, option: usize, choices: &Choices, env: &Env) -> bool {
        self.steps[step].groups[group].kind != GroupKind::All
            && !matches!(self.option_type(step, group, option, choices, env), OptType::Required | OptType::NotUsable)
    }

    /// A click on an option: picks it (dropping the others in a pick-one group) or, where
    /// that's allowed, un-picks it.
    pub fn click(&self, step: usize, group: usize, option: usize, choices: &mut Choices, env: &Env) {
        if !self.can_change(step, group, option, choices, env) {
            return;
        }
        let kind = self.steps[step].groups[group].kind;
        let Some(Some(picks)) = choices.steps.get_mut(step) else { return };
        let pick = &mut picks[group];
        match kind {
            GroupKind::ExactlyOne => {
                pick.fill(false);
                pick[option] = true;
            }
            GroupKind::AtMostOne => {
                let was = pick[option];
                pick.fill(false);
                pick[option] = !was;
            }
            _ => pick[option] = !pick[option],
        }
        self.prepare_step(step, choices, env);
    }

    /// What still has to be answered on this step before moving on, if anything.
    pub fn step_problem(&self, step: usize, choices: &Choices) -> Option<String> {
        for (gi, group) in self.steps[step].groups.iter().enumerate() {
            let n = (0..group.options.len()).filter(|&oi| choices.picked(step, gi, oi)).count();
            let short = match group.kind {
                GroupKind::ExactlyOne => n != 1,
                GroupKind::AtLeastOne => n == 0,
                _ => false,
            };
            // A group with nothing usable can't be answered, so it doesn't hold things up.
            if short && !group.options.is_empty() {
                return Some(format!("Choose an option under “{}”", group.name));
            }
        }
        None
    }

    /// Every file and folder to install for these answers, in the order to copy them.
    pub fn plan(&self, choices: &Choices, env: &Env) -> Vec<FileItem> {
        let mut items = self.required.clone();
        for si in 0..self.steps.len() {
            if !self.step_visible(si, choices, env) {
                continue;
            }
            let flags = self.flags(choices, env, si);
            for (gi, group) in self.steps[si].groups.iter().enumerate() {
                for (oi, opt) in group.options.iter().enumerate() {
                    let picked = choices.picked(si, gi, oi);
                    let usable = self.type_with(opt, &flags, env) != OptType::NotUsable;
                    items.extend(opt.files.iter().filter(|f| picked || f.always || (f.if_usable && usable)).cloned());
                }
            }
        }
        let flags = self.flags(choices, env, self.steps.len());
        for (cond, files) in &self.conditional {
            if eval(cond, &flags, env) {
                items.extend(files.iter().cloned());
            }
        }
        // Stable, so equal priorities keep the order they were listed in.
        items.sort_by_key(|f| f.priority);
        items
    }
}

fn eval(c: &Cond, flags: &HashMap<String, String>, env: &Env) -> bool {
    match c {
        Cond::All(parts) => parts.iter().all(|p| eval(p, flags, env)),
        Cond::Any(parts) => parts.iter().any(|p| eval(p, flags, env)),
        Cond::Flag { name, value } => flags.get(name).map(String::as_str).unwrap_or_default() == value,
        Cond::File { file, state } => {
            let actual = match env.plugins.get(file) {
                Some(true) => "active",
                Some(false) => "inactive",
                None => "missing",
            };
            actual == state
        }
        Cond::GameVersion(wanted) => {
            let parse = |s: &str| -> Vec<u64> { s.split('.').map(|p| p.trim().parse().unwrap_or(0)).collect() };
            env.game_version.as_deref().is_none_or(|have| parse(have) >= parse(wanted))
        }
        Cond::Always => true,
    }
}

// ---------------------------------------------------------------------------
// Copying the chosen files
// ---------------------------------------------------------------------------

/// A path from the config as safe, separate parts: either slash works, and nothing may
/// climb out of the folder it's meant to stay in.
fn parts(path: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for part in path.split(['/', '\\']) {
        match part.trim() {
            "" | "." => {}
            ".." => bail!("The mod's installer points outside its own folder"),
            p if p.contains(':') => bail!("The mod's installer points outside its own folder"),
            p => out.push(p.to_string()),
        }
    }
    Ok(out)
}

/// Follows `rel` from `base`, matching each name whatever its case (installers are written
/// on Windows, where that never matters).
fn resolve(base: &Path, rel: &[String]) -> Option<PathBuf> {
    let mut cur = base.to_path_buf();
    for part in rel {
        let exact = cur.join(part);
        cur = if exact.exists() {
            exact
        } else {
            fs::read_dir(&cur).ok()?.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part))?.path()
        };
    }
    Some(cur)
}

/// Where a file named by the installer (an option's picture, say) sits on disk.
pub fn locate(base: &Path, path: &str) -> Option<PathBuf> {
    resolve(base, &parts(path).ok()?).filter(|p| p.is_file())
}

fn copy_file(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(from, to).with_context(|| format!("Couldn't copy {}", from.display()))?;
    Ok(())
}

/// Copies the planned files from the extracted archive (`base`) into `dest`, which stands
/// for the game's Data folder. Returns how many files were copied; items the archive
/// doesn't actually contain are skipped, as other mod managers do.
pub fn copy_plan(base: &Path, plan: &[FileItem], dest: &Path) -> Result<usize> {
    let mut copied = 0;
    fs::create_dir_all(dest)?;
    for item in plan {
        let Some(source) = resolve(base, &parts(&item.source)?) else { continue };
        let wanted = item.destination.as_deref().unwrap_or(&item.source);
        let mut to = parts(wanted)?;
        // Some installers spell out the Data folder; everything here is already inside it.
        if to.first().is_some_and(|p| p.eq_ignore_ascii_case("data")) && item.destination.is_some() {
            to.remove(0);
        }
        if item.folder {
            if !source.is_dir() {
                continue;
            }
            let target = to.iter().fold(dest.to_path_buf(), |p, part| p.join(part));
            for entry in WalkDir::new(&source).into_iter().flatten().filter(|e| e.file_type().is_file()) {
                copy_file(entry.path(), &target.join(entry.path().strip_prefix(&source)?))?;
                copied += 1;
            }
        } else {
            if !source.is_file() {
                continue;
            }
            // A destination that's empty or ends in a slash names a folder to drop the file in.
            if to.is_empty() || wanted.ends_with(['/', '\\']) {
                to.push(source.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
            }
            copy_file(&source, &to.iter().fold(dest.to_path_buf(), |p, part| p.join(part)))?;
            copied += 1;
        }
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="http://qconsulting.ca/fo3/ModConfig5.0.xsd">
  <moduleName>Test Mod</moduleName>
  <requiredInstallFiles>
    <folder source="Core" destination="" />
  </requiredInstallFiles>
  <installSteps order="Explicit">
    <installStep name="Body">
      <optionalFileGroups order="Explicit">
        <group name="Body type" type="SelectExactlyOne">
          <plugins order="Explicit">
            <plugin name="Slim">
              <description><![CDATA[The slim one.<br />Second line]]></description>
              <image path="fomod\slim.png" />
              <files><folder source="Bodies\Slim" destination="meshes" priority="1" /></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor>
            </plugin>
            <plugin name="Heavy">
              <description>The heavy one.</description>
              <conditionFlags><flag name="heavy">On</flag></conditionFlags>
              <files><folder source="Bodies\Heavy" destination="meshes" priority="1" /></files>
              <typeDescriptor><type name="Recommended"/></typeDescriptor>
            </plugin>
          </plugins>
        </group>
        <group name="Extras" type="SelectAny">
          <plugins order="Explicit">
            <plugin name="Patch for Other Mod">
              <description>Needs Other.esp</description>
              <files><file source="Patches\Other Patch.esp" destination="" /></files>
              <typeDescriptor>
                <dependencyType>
                  <defaultType name="NotUsable"/>
                  <patterns>
                    <pattern>
                      <dependencies operator="And"><fileDependency file="Other.esp" state="Active"/></dependencies>
                      <type name="Recommended"/>
                    </pattern>
                  </patterns>
                </dependencyType>
              </typeDescriptor>
            </plugin>
            <plugin name="Readme">
              <description/>
              <files><file source="Docs\readme.txt" destination="Docs\Test Mod.txt" /></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor>
            </plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
    <installStep name="Heavy extras">
      <visible><flagDependency flag="heavy" value="On"/></visible>
      <optionalFileGroups order="Explicit">
        <group name="Physics" type="SelectAtMostOne">
          <plugins order="Explicit">
            <plugin name="Bounce">
              <description>Adds physics.</description>
              <conditionFlags><flag name="physics">On</flag></conditionFlags>
              <typeDescriptor><type name="Optional"/></typeDescriptor>
            </plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
  </installSteps>
  <conditionalFileInstalls>
    <patterns>
      <pattern>
        <dependencies operator="And">
          <flagDependency flag="heavy" value="On"/>
          <flagDependency flag="physics" value="On"/>
        </dependencies>
        <files><file source="Physics\heavy.xml" destination="SKSE\Plugins\heavy.xml" /></files>
      </pattern>
    </patterns>
  </conditionalFileInstalls>
</config>"#;

    fn sources(plan: &[FileItem]) -> Vec<&str> {
        plan.iter().map(|f| f.source.as_str()).collect()
    }

    #[test]
    fn walks_the_questions() {
        let cfg = Config::parse(XML).unwrap();
        assert_eq!(cfg.name, "Test Mod");
        assert_eq!(cfg.steps.len(), 2);
        assert_eq!(cfg.steps[0].groups[0].options[0].description, "The slim one.\nSecond line");
        let env = Env::default();
        let mut c = Choices::default();

        // Defaults: the recommended body; the patch can't be picked without Other.esp.
        cfg.prepare_step(0, &mut c, &env);
        assert!(!c.picked(0, 0, 0) && c.picked(0, 0, 1));
        assert_eq!(cfg.option_type(0, 1, 0, &c, &env), OptType::NotUsable);
        assert!(!c.picked(0, 1, 0) && !cfg.can_change(0, 1, 0, &c, &env));
        assert_eq!(cfg.step_problem(0, &c), None);

        // Heavy sets a flag that brings in the second step, and its own extras.
        assert_eq!(cfg.next_step(1, &c, &env), Some(1));
        cfg.prepare_step(1, &mut c, &env);
        assert!(!c.picked(1, 0, 0));
        assert_eq!(sources(&cfg.plan(&c, &env)), ["Core", "Bodies\\Heavy"]);
        cfg.click(1, 0, 0, &mut c, &env);
        assert_eq!(sources(&cfg.plan(&c, &env)), ["Core", "Physics\\heavy.xml", "Bodies\\Heavy"]);
        // A pick-one-or-none option can be un-picked again.
        cfg.click(1, 0, 0, &mut c, &env);
        assert!(!c.picked(1, 0, 0));
        cfg.click(1, 0, 0, &mut c, &env);

        // Going back to Slim hides the second step; what was picked there no longer counts.
        cfg.click(0, 0, 0, &mut c, &env);
        assert!(c.picked(0, 0, 0) && !c.picked(0, 0, 1));
        assert_eq!(cfg.next_step(1, &c, &env), None);
        cfg.click(0, 1, 1, &mut c, &env);
        assert_eq!(sources(&cfg.plan(&c, &env)), ["Core", "Docs\\readme.txt", "Bodies\\Slim"]);
        // In a pick-exactly-one group, clicking the picked option leaves it picked.
        cfg.click(0, 0, 0, &mut c, &env);
        assert!(c.picked(0, 0, 0));
    }

    #[test]
    fn options_follow_installed_plugins() {
        let cfg = Config::parse(XML).unwrap();
        let env = Env { plugins: [("other.esp".to_string(), true)].into(), game_version: None };
        let mut c = Choices::default();
        cfg.prepare_step(0, &mut c, &env);
        assert_eq!(cfg.option_type(0, 1, 0, &c, &env), OptType::Recommended);
        assert!(c.picked(0, 1, 0));
        // Switched off isn't the same as active.
        let off = Env { plugins: [("other.esp".to_string(), false)].into(), game_version: None };
        let mut c = Choices::default();
        cfg.prepare_step(0, &mut c, &off);
        assert!(!c.picked(0, 1, 0));
    }

    #[test]
    fn copies_the_chosen_files() {
        let root = std::env::temp_dir().join(format!("smm-fomod-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (base, dest) = (root.join("archive"), root.join("out"));
        for (path, text) in [
            ("core/Test.esp", "esp"),
            ("Bodies/Heavy/actors/body.nif", "heavy"),
            ("Bodies/Slim/actors/body.nif", "slim"),
            ("Docs/readme.txt", "hello"),
            ("Physics/heavy.xml", "<x/>"),
        ] {
            let p = base.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        let cfg = Config::parse(XML).unwrap();
        let env = Env::default();
        let mut c = Choices::default();
        cfg.prepare_step(0, &mut c, &env);
        cfg.click(0, 1, 1, &mut c, &env);
        cfg.prepare_step(1, &mut c, &env);
        cfg.click(1, 0, 0, &mut c, &env);
        assert_eq!(copy_plan(&base, &cfg.plan(&c, &env), &dest).unwrap(), 4);
        let read = |p: &str| fs::read_to_string(dest.join(p)).unwrap_or_default();
        // "Core" in the config, "core" on disk: found all the same.
        assert_eq!(read("Test.esp"), "esp");
        assert_eq!(read("meshes/actors/body.nif"), "heavy");
        assert_eq!(read("Docs/Test Mod.txt"), "hello");
        assert_eq!(read("SKSE/Plugins/heavy.xml"), "<x/>");
        assert!(!dest.join("Docs/readme.txt").exists());

        // Paths that try to leave the mod's folder are refused.
        let escape = FileItem { source: "..\\..\\secret.txt".into(), destination: None, folder: false, priority: 0, always: false, if_usable: false };
        assert!(copy_plan(&base, &[escape], &dest).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_utf16() {
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(XML.replace("UTF-8", "UTF-16").encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(Config::parse(&decode(&bytes)).unwrap().steps.len(), 2);
    }

    /// Runs every `*.xml` in the folder named by `FOMOD_SAMPLES` (real installers from
    /// published mods) through the parser and a default walk-through:
    /// `FOMOD_SAMPLES=… cargo test -- --ignored real_installers --nocapture`.
    #[test]
    #[ignore]
    fn real_installers() {
        let dir = std::env::var("FOMOD_SAMPLES").expect("set FOMOD_SAMPLES to a folder of ModuleConfig files");
        let mut seen = 0;
        for entry in fs::read_dir(dir).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "xml")) {
            let cfg = load(&entry.path()).unwrap_or_else(|e| panic!("{}: {e:#}", entry.path().display()));
            let env = Env { plugins: HashMap::new(), game_version: Some("1.6.1170.0".into()) };
            let mut c = Choices::default();
            let mut shown = 0;
            let mut step = cfg.next_step(0, &c, &env);
            while let Some(s) = step {
                cfg.prepare_step(s, &mut c, &env);
                assert_eq!(cfg.step_problem(s, &c), None, "{}: step {s}", entry.path().display());
                shown += 1;
                step = cfg.next_step(s + 1, &c, &env);
            }
            let plan = cfg.plan(&c, &env);
            let options: usize = cfg.steps.iter().flat_map(|s| &s.groups).map(|g| g.options.len()).sum();
            println!("{:<55} {:>2} steps ({shown} shown), {options:>3} options, {:>3} items by default — {}", entry.file_name().to_string_lossy(), cfg.steps.len(), plan.len(), cfg.name);
            assert!(!cfg.steps.is_empty() || !plan.is_empty(), "{}: nothing read", entry.path().display());
            seen += 1;
        }
        assert!(seen > 0, "no samples found");
    }
}
