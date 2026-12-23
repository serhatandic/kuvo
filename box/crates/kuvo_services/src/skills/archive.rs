//! The skills in a ZIP, read without unpacking it anywhere.

use std::{collections::BTreeMap, io::{Cursor, Read}};

use super::{names::is_relative_file, store::{SKILL_FILE_LIMIT, SKILL_MAX_FILES, SkillFailure, SkillPackage, named_package, pack_file, too_large, too_many_files}};

/// How large a ZIP itself may be. (What it unpacks to is held to a skill's own limits.)
pub(crate) const ZIP_BYTES: usize = 40 * 1024 * 1024;
const ENTRIES: usize = 20_000;

/// Each skill, and its folder in the ZIP ("": its top). One inside another is part of it.
pub(crate) fn skills(bytes: &[u8], file_name: &str) -> Result<Vec<(String, Result<SkillPackage, SkillFailure>)>, SkillFailure> {
    let bad = || SkillFailure::new(422, format!("{file_name} couldn’t be read as a ZIP."));
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| bad())?;
    if zip.len() > ENTRIES { return Err(SkillFailure::new(422, format!("{file_name} has more than {ENTRIES} files."))); }
    let mut names = BTreeMap::new();
    for index in 0..zip.len() {
        let entry = zip.by_index(index).map_err(|_| bad())?;
        let name = entry.name().map_err(|_| bad())?.into_owned();
        if entry.is_file() && !entry.is_symlink() { names.insert(name, index); }
    }
    let mut folders: Vec<String> = names.keys().filter_map(|name| {
        let folder = if name == "SKILL.md" { "" } else { name.strip_suffix("/SKILL.md")? };
        (folder.is_empty() || (is_relative_file(folder) && !folder.starts_with("__MACOSX"))).then(|| folder.to_owned())
    }).collect();
    folders.sort();
    let all = folders.clone();
    folders.retain(|folder| !all.iter().any(|outer| !outer.is_empty() && folder.strip_prefix(outer.as_str()).is_some_and(|rest| rest.starts_with('/'))));
    let top_name = file_name.trim_end_matches(".zip");
    Ok(folders.into_iter().map(|folder| {
        let inside: Vec<(String, usize)> = names.iter().filter_map(|(name, index)| {
            let rel = if folder.is_empty() { name.as_str() } else { name.strip_prefix(folder.as_str())?.strip_prefix('/')? };
            // (Hidden files, and the folder a Mac adds, aren't the skill's.)
            (!rel.split('/').any(|part| part.starts_with('.') || part == "__MACOSX")).then(|| (rel.to_owned(), *index))
        }).collect();
        let package = package(&mut zip, &inside, if folder.is_empty() { top_name } else { folder.rsplit('/').next().unwrap_or(&folder) });
        (folder, package)
    }).collect())
}

fn package(zip: &mut zip::ZipArchive<Cursor<&[u8]>>, inside: &[(String, usize)], fallback: &str) -> Result<SkillPackage, SkillFailure> {
    if inside.len() > SKILL_MAX_FILES { return Err(too_many_files(inside.len())); }
    let (mut files, mut total) = (Vec::new(), 0usize);
    for (rel, index) in inside {
        if !is_relative_file(rel) || rel.contains(':') { return Err(SkillFailure::new(422, "The skill has an unsupported path.")); }
        let entry = zip.by_index(*index).map_err(|_| SkillFailure::new(422, format!("{rel} couldn’t be read in the ZIP.")))?;
        // (What the ZIP says of a size is only a claim.)
        let mut bytes = Vec::new();
        entry.take((SKILL_FILE_LIMIT - total) as u64 + 1).read_to_end(&mut bytes)
            .map_err(|_| SkillFailure::new(422, format!("{rel} couldn’t be read in the ZIP.")))?;
        total += bytes.len();
        if total > SKILL_FILE_LIMIT { return Err(too_large(None)); }
        files.push(pack_file(rel, &bytes));
    }
    named_package(fallback, files)
}
