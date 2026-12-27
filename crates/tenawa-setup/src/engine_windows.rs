//! Placing the engine on Windows (decision 0121). Compiled and tested on every operating system: what differs
//! is asked of the [`Place`], so the tests run it with stand-ins.
//!
//! In order, and each step stops the install when it fails:
//!
//! 1. `%LOCALAPPDATA%` names the folder; Windows' own `tar.exe` (the one in `%SystemRoot%\System32`, whatever
//!    other `tar` comes first on `PATH`) is found. Nothing has been fetched yet.
//! 2. The release list of the tested version is fetched. The SHA-256 it states for the Windows build must be
//!    the one tenawa was built with ([`tenawa_core::engine::TESTED_WINDOWS_SHA256`]); else the build is not
//!    fetched.
//! 3. The build is fetched and its SHA-256 must be that value; else nothing of it is unpacked.
//! 4. It is unpacked into a folder that is the account's alone, and must hold the program and ConPTY.
//! 5. The unpacked program is asked for its version (`--version` starts no engine).
//! 6. It is put into the engine installer's folder: every file is looked at before the first is written, and a
//!    file that is there and differs is left and stops the install. When another account may write the folder,
//!    a folder in it that a file goes into or a file that would be kept (or that cannot be told), nothing is
//!    put there. Each file is written whole under a name of tenawa's and then given its name, never over
//!    something that is there, `herdr-core.exe` last: a run that is cut leaves no half file under a name of
//!    the engine, and the next run finishes it (or, when the cut came after the program had its name, removes
//!    what was left beside it). Who may write is asked of each file too, while it has the temporary name: a
//!    file may get rights that its folder does not have. What this run wrote is taken back when a later step
//!    fails.
//!
//! **No signature is checked** (the macOS app bundle is the one signature tenawa checks): the value built
//! into tenawa fixes the exact bytes. `PATH` is not edited and no `hc` is made: the service looks in this
//! folder itself.

use super::{
    CHECK_LIMIT, EngineError, EngineThere, Installed, Layout, MAX_BUILD_BYTES, MAX_TEXT_BYTES, NotPlaced,
    RELEASES_ENV, RELEASES_URL, STAGE_DIR, Signature, UNPACKED_DIR, VERSION_LIMIT, WINDOWS_ARCHIVE,
    ask_version, placed_now, read_manifest, sha256_hex,
};
use crate::boundary::{is_full_windows_entry, is_program};
use crate::made;
use crate::place::Place;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use tenawa_core::engine::{TESTED_VERSION, windows_install_dir};
use tenawa_engine::{WINDOWS_PROGRAM, find_on_path_by, find_windows_engine};

/// Windows' own unpacker, which opens zips.
const TAR: &str = "tar.exe";
/// What the build holds beside the program, copied with it: ConPTY (required), and the notices.
const CONPTY: &str = "conpty";
const CONPTY_LIBRARY: &str = "conpty.dll";
const BESIDE: [&str; 3] = [CONPTY, "THIRD-PARTY-NOTICES", "LICENSE"];
/// What a file is called until it is whole: its own name and this.
const BEING_PLACED: &str = ".tenawa-new";

/// The variables the search of the engine and of `tar` reads, as a map.
fn search_env(place: &Place<'_>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if let Some(path) = place.path_value() {
        env.insert("PATH".to_string(), path);
    }
    if let Some(local) = place.var("LOCALAPPDATA") {
        env.insert("LOCALAPPDATA".to_string(), local);
    }
    env
}

/// The engine program that is there: on `PATH`, else in the installer's folder ([`find_windows_engine`]).
pub(super) fn there(place: &Place<'_>) -> Option<PathBuf> {
    find_windows_engine(&search_env(place), is_full_windows_entry, is_program)
}

/// A folder as Windows compares names: no case, one kind of separator, none at the end.
fn folder_name(path: &str) -> String {
    path.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// Windows' own `tar.exe`: the first `tar.exe` of `PATH` that lies in `%SystemRoot%\System32`. Another one
/// before it (the one of Git is often first) is passed over.
fn system_tar(place: &Place<'_>) -> Option<PathBuf> {
    let root = place.var("SystemRoot").or_else(|| place.var("SYSTEMROOT")).or_else(|| place.var("windir"))?;
    let system = folder_name(&format!("{}\\System32", root.trim_end_matches(['\\', '/'])));
    let in_system = |candidate: &Path| {
        let text = candidate.display().to_string();
        let folder = text.rfind(['\\', '/']).map_or("", |at| &text[..at]);
        folder_name(folder) == system && is_program(candidate)
    };
    find_on_path_by(&search_env(place), TAR, is_full_windows_entry, in_system)
}

/// The folder of the engine's installer, when `%LOCALAPPDATA%` names one.
fn official_folder(place: &Place<'_>) -> Option<PathBuf> {
    let local = place.var("LOCALAPPDATA").filter(|local| is_full_windows_entry(local))?;
    Some(windows_install_dir(Path::new(&local)))
}

/// A run that was cut after the program had its name leaves the temporary name beside it, and no later run
/// installs: it is removed here. The name is tenawa's own, and a failure to remove it stops nothing.
pub(super) fn clear_leftover(place: &Place<'_>) {
    if let Some(folder) = official_folder(place) {
        let _ = fs::remove_file(being_placed(&folder.join(WINDOWS_PROGRAM)));
    }
}

/// What can be told before anything is downloaded and would end the install: nowhere to put the engine, no
/// `tar.exe` of Windows, or something in the destination that the placing refuses.
pub(super) fn cannot_place(place: &Place<'_>) -> Option<EngineError> {
    let Some(folder) = official_folder(place) else { return Some(EngineError::NoOwnFolder) };
    if system_tar(place).is_none() {
        return Some(EngineError::NoWindowsTar);
    }
    look_at_destination(place, &folder).err().map(|why| EngineError::NotPlaced { folder, why })
}

/// What stands in the destination before anything is written there: the program's name is taken, the folder is
/// no folder, or another account may write (or nobody can tell) the folder or what is beside the program in it.
/// Asked before the download and again by the placing, so that the two cannot drift apart. (The placing also
/// asks of every folder and file it makes.)
fn look_at_destination(place: &Place<'_>, folder: &Path) -> Result<(), NotPlaced> {
    let there = |path: &Path| fs::symlink_metadata(path).is_ok();
    let program = folder.join(WINDOWS_PROGRAM);
    if there(&program) {
        return Err(NotPlaced::Taken(program));
    }
    if there(folder) && !folder.is_dir() {
        return Err(NotPlaced::Taken(folder.to_path_buf()));
    }
    for path in std::iter::once(folder.to_path_buf()).chain(BESIDE.map(|name| folder.join(name))) {
        if there(&path) {
            only_ours(place, &path, &path)?;
        }
    }
    Ok(())
}

/// Install, then ask the placed program for its version, as for any engine.
pub(super) fn install_and_ask(place: &Place<'_>, pinned: &str) -> Result<EngineThere, EngineError> {
    let (program, installed) = install(place, pinned)?;
    let placed = placed_now(&installed.created);
    let version = ask_version(place, &program).map_err(|error| EngineError::Placed {
        program: program.clone(),
        problem: Box::new(error),
        placed: placed.clone(),
    })?;
    Ok(EngineThere {
        program,
        version,
        installed: true,
        on_path: place.find(WINDOWS_PROGRAM).is_some(),
        signature: installed.signature,
        app_bundle: installed.layout == Layout::AppBundle,
        placed,
    })
}

/// Steps 1 to 6 of the module, with `pinned` as the SHA-256 the build must have.
fn install(place: &Place<'_>, pinned: &str) -> Result<(PathBuf, Installed), EngineError> {
    let folder = official_folder(place).ok_or(EngineError::NoOwnFolder)?;
    let tar = system_tar(place).ok_or(EngineError::NoWindowsTar)?;
    let releases = place.var(RELEASES_ENV).unwrap_or_else(|| RELEASES_URL.to_string());
    let releases = releases.trim_end_matches('/');
    // An error does not repeat an address that the environment gave: it may hold what is not to be shown.
    let named = |url: &str| match releases == RELEASES_URL {
        true => url.to_string(),
        false => match url.strip_prefix(releases) {
            Some(rest) => format!("${RELEASES_ENV}{rest}"),
            None => format!("${RELEASES_ENV}"),
        },
    };
    let fetch = |what: &'static str, url: &str, max: usize| {
        place.boundary.fetch(url, max).map_err(|problem| EngineError::Fetch {
            what,
            url: named(url),
            problem,
        })
    };
    let manifest_url = format!("{releases}/core/{TESTED_VERSION}/manifest.json");
    let manifest = fetch("The engine's release list", &manifest_url, MAX_TEXT_BYTES)?;
    let wrong = |problem: String| EngineError::Manifest { url: named(&manifest_url), problem };
    let build = read_manifest(&manifest, TESTED_VERSION, place.platform.engine_target()).map_err(wrong)?;
    // The list and the build come from one place: the value built into tenawa is what neither can change.
    if build.sha256 != pinned {
        return Err(EngineError::OtherBuild {
            url: named(&manifest_url),
            stated: build.sha256,
            built_in: pinned.to_string(),
        });
    }
    let archive = fetch("The engine build", &build.url, MAX_BUILD_BYTES)?;
    let found = sha256_hex(&archive);
    if found != pinned {
        return Err(EngineError::Integrity { expected: pinned.to_string(), found });
    }

    made::create_own_folders(place).map_err(|error| EngineError::Stage(error.to_string()))?;
    let stage = place.dirs.data.join(STAGE_DIR);
    let placed = unpack_and_place(place, &tar, &archive, &stage, &folder);
    let _ = fs::remove_dir_all(&stage);
    let (program, created) = placed?;
    Ok((program, Installed { signature: Signature::NotChecked, layout: Layout::Plain, created }))
}

/// Steps 4 to 6.
fn unpack_and_place(
    place: &Place<'_>,
    tar: &Path,
    archive: &[u8],
    stage: &Path,
    folder: &Path,
) -> Result<(PathBuf, Vec<PathBuf>), EngineError> {
    match fs::remove_dir_all(stage) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(EngineError::StaleStage { folder: stage.to_path_buf(), problem: error.to_string() });
        }
        _ => {}
    }
    let (archive_file, unpacked) = (stage.join(WINDOWS_ARCHIVE), stage.join(UNPACKED_DIR));
    tenawa_store::ensure_private_folder(stage)
        .and_then(|()| tenawa_store::ensure_private_folder(&unpacked))
        .and_then(|()| tenawa_store::write_private_file(&archive_file, archive))
        .map_err(|error| EngineError::Stage(error.to_string()))?;

    let (archive_arg, unpacked_arg) = (archive_file.display().to_string(), unpacked.display().to_string());
    let ran = place
        .run(tar, &["-xf", &archive_arg, "-C", &unpacked_arg], CHECK_LIMIT)
        .map_err(|error| EngineError::Unpack(error.to_string()))?;
    if !ran.ok() {
        return Err(EngineError::Unpack(ran.said()));
    }
    let program = unpacked.join(WINDOWS_PROGRAM);
    if !program.is_file() || !unpacked.join(CONPTY).join(CONPTY_LIBRARY).is_file() {
        return Err(EngineError::Incomplete);
    }
    let asked = place
        .run(&program, &["--version"], VERSION_LIMIT)
        .map_err(|error| EngineError::DoesNotRun(error.to_string()))?;
    if !asked.ok() {
        return Err(EngineError::DoesNotRun(asked.said()));
    }
    put_in_place(place, &unpacked, folder)
        .map_err(|why| EngineError::NotPlaced { folder: folder.to_path_buf(), why })
}

/// The files of `from`, with the folders between, as paths relative to it. A link is not followed and not
/// taken (the build holds none).
fn files_in(from: &Path, inside: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    let full = from.join(inside);
    let kind = fs::symlink_metadata(&full)?.file_type();
    if kind.is_file() {
        found.push(inside.to_path_buf());
    } else if kind.is_dir() {
        for entry in fs::read_dir(&full)? {
            files_in(from, &inside.join(entry?.file_name()), found)?;
        }
    }
    Ok(())
}

/// What this run put into the folder, so that it can be taken back.
#[derive(Default)]
struct Written {
    files: Vec<PathBuf>,
    folders: Vec<PathBuf>,
}

impl Written {
    /// The folder `path` and the ones above it that are not there, made and remembered.
    fn folder(&mut self, path: &Path) -> io::Result<()> {
        if path.is_dir() {
            return Ok(());
        }
        if let Some(above) = path.parent() {
            self.folder(above)?;
        }
        fs::create_dir(path)?;
        self.folders.push(path.to_path_buf());
        Ok(())
    }

    /// Put the file `from` at `to`: written whole under a name of tenawa's, then given its name by a link,
    /// which is refused when something is there (a rename of Windows would replace it).
    fn file(&mut self, place: &Place<'_>, from: &Path, to: &Path) -> Result<(), NotPlaced> {
        let temporary = being_placed(to);
        let placed = copy_new(from, &temporary).map_err(NotPlaced::from).and_then(|()| {
            // Both names of a link are one file, with one access list.
            only_ours(place, &temporary, to)?;
            place.boundary.before_replace(to);
            fs::hard_link(&temporary, to).map_err(|error| match error.kind() {
                io::ErrorKind::AlreadyExists => NotPlaced::Taken(to.to_path_buf()),
                _ => error.into(),
            })
        });
        let _ = fs::remove_file(&temporary);
        match placed {
            Ok(()) => {
                self.files.push(to.to_path_buf());
                Ok(())
            }
            Err(why) => Err(why),
        }
    }

    fn take_back(self) {
        for file in self.files {
            let _ = fs::remove_file(file);
        }
        for folder in self.folders.into_iter().rev() {
            // Only an empty one goes.
            let _ = fs::remove_dir(folder);
        }
    }
}

fn being_placed(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(BEING_PLACED);
    name.into()
}

/// Copy `from` to `to`, which must not be there, and have it on the disk.
fn copy_new(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = fs::File::open(from)?;
    let mut target = fs::OpenOptions::new().write(true).create_new(true).open(to)?;
    io::copy(&mut source, &mut target)?;
    target.sync_all()
}

/// Refuse what another account may write, and what nobody can tell that of. A link is judged together with
/// what it leads to. `named` is what the person is told: for a file that does not have its name yet, that name.
fn only_ours(place: &Place<'_>, path: &Path, named: &Path) -> Result<(), NotPlaced> {
    match place.boundary.writable_by_others(path) {
        Ok(false) => Ok(()),
        Ok(true) => Err(NotPlaced::WritableByOthers(named.to_path_buf())),
        Err(error) => Err(NotPlaced::AccessUnknown { path: named.to_path_buf(), problem: error.to_string() }),
    }
}

/// Step 6: the unpacked build into `folder`, the program last.
fn put_in_place(
    place: &Place<'_>,
    unpacked: &Path,
    folder: &Path,
) -> Result<(PathBuf, Vec<PathBuf>), NotPlaced> {
    look_at_destination(place, folder)?;
    let program = folder.join(WINDOWS_PROGRAM);
    let there = |path: &Path| fs::symlink_metadata(path).is_ok();
    let mut files = Vec::new();
    for name in BESIDE {
        if unpacked.join(name).exists() {
            files_in(unpacked, Path::new(name), &mut files)?;
        }
    }
    // Every destination is looked at before the first file is written.
    let (mut missing, mut kept) = (Vec::new(), Vec::new());
    for relative in files {
        let target = folder.join(&relative);
        if !there(&target) {
            missing.push(relative);
        } else if fs::read(&target).ok() == Some(fs::read(unpacked.join(&relative))?) {
            kept.push(target);
        } else {
            return Err(NotPlaced::Differs(target));
        }
    }
    missing.push(PathBuf::from(WINDOWS_PROGRAM));
    let targets: Vec<PathBuf> = missing.iter().map(|relative| folder.join(relative)).collect();

    let mut written = Written::default();
    let placed = (|| -> Result<(), NotPlaced> {
        // The folders first: who may write one is asked of the folder itself.
        let mut folders = vec![folder.to_path_buf()];
        for target in targets.iter().chain(&kept) {
            if let Some(above) = target.parent()
                && !folders.iter().any(|known| known == above)
            {
                folders.push(above.to_path_buf());
            }
        }
        for one in &folders {
            written.folder(one)?;
        }
        for path in folders.iter().chain(&kept) {
            only_ours(place, path, path)?;
        }
        // What a run that was cut left under a name of tenawa's is never written through.
        for target in targets.iter().chain(&kept) {
            match fs::remove_file(being_placed(target)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
                _ => {}
            }
        }
        for (relative, target) in missing.iter().zip(&targets) {
            written.file(place, &unpacked.join(relative), target)?;
        }
        Ok(())
    })();
    match placed {
        // The folders this run made and the files it put there: nothing that was there already.
        Ok(()) => Ok((program, written.folders.into_iter().chain(written.files).collect())),
        Err(error) => {
            written.take_back();
            Err(error)
        }
    }
}

#[cfg(test)]
#[path = "engine_windows/tests.rs"]
mod tests;
