use super::*;

pub(super) enum Preview {
    Loading,
    Text(String),
    CurrentFile(String),
    /// Nothing to preview here (a kind of file that has none).
    Message(String),
    /// It couldn't be read, in the box's words.
    Failed(String),
}

/// The shelf the box assigned to this output.
pub fn output_kind(artifact: &Artifact) -> OutputKind {
    match artifact.shelf.as_str() {
        "images" => OutputKind::Images,
        "data" => OutputKind::Data,
        "code" => OutputKind::Code,
        _ => OutputKind::Docs,
    }
}

pub(super) fn output_icon(artifact: &Artifact) -> IconName {
    match output_kind(artifact) {
        OutputKind::Images => IconName::Image,
        OutputKind::Data => IconName::Chart,
        OutputKind::Code => IconName::Terminal,
        OutputKind::Docs | OutputKind::All => {
            if artifact.kind == "page" {
                IconName::Globe
            } else {
                IconName::File
            }
        }
    }
}

/// For each listed file whose name another listed file has too, the end of its folder that tells
/// them apart (`src`, `tests`; `kuvo/src` where the last folders match too).
pub(super) fn telling_folders(artifacts: &[Artifact]) -> HashMap<String, String> {
    let mut by_name: HashMap<&str, Vec<&Artifact>> = HashMap::new();
    for artifact in artifacts {
        by_name.entry(artifact.name.as_str()).or_default().push(artifact);
    }
    let mut told = HashMap::new();
    for same in by_name.into_values().filter(|same| same.len() > 1) {
        let folders: Vec<Vec<&str>> = same.iter()
            .map(|artifact| artifact.path.rsplit('/').skip(1).filter(|part| !part.is_empty()).collect())
            .collect();
        let deepest = folders.iter().map(Vec::len).max().unwrap_or(0);
        // The fewest folders from the end that make each one's differ (all of them, at most).
        let depth = (1..=deepest.max(1)).find(|depth| {
            let ends: HashSet<Vec<&str>> = folders.iter().map(|parts| parts.iter().take(*depth).copied().collect()).collect();
            ends.len() == folders.len()
        }).unwrap_or(deepest.max(1));
        for (artifact, parts) in same.iter().zip(&folders) {
            let mut end: Vec<&str> = parts.iter().take(depth).copied().collect();
            end.reverse();
            if !end.is_empty() {
                told.insert(artifact.id.clone(), end.join("/"));
            }
        }
    }
    told
}

pub(super) fn ext_tag(name: &str) -> String {
    name.rsplit('.')
        .next()
        .filter(|ext| ext.len() <= 4 && *ext != name)
        .map(|ext| ext.to_ascii_uppercase())
        .unwrap_or_else(|| "FILE".into())
}

pub(super) fn append_outputs(outputs: &mut Outputs, page: Outputs) {
    let mut ids: HashSet<_> = outputs.artifacts.iter().map(|artifact| artifact.id.clone()).collect();
    outputs.artifacts.extend(page.artifacts.into_iter().filter(|artifact| ids.insert(artifact.id.clone())));
    outputs.next = page.next;
    // (Each page says how every computer answered it, its words winning; but one an earlier page
    // had words for keeps them: its newer rows that page left out are still missing.)
    let mut computers = page.computers;
    for earlier in std::mem::take(&mut outputs.computers).into_iter().filter(|computer| computer.note().is_some()) {
        match computers.iter_mut().find(|computer| computer.id == earlier.id) {
            Some(now) if now.note().is_none() => *now = earlier,
            Some(_) => {}
            None => computers.push(earlier),
        }
    }
    outputs.computers = computers;
}

pub(super) fn refresh_outputs<E>(mut first: Outputs, pages: usize, mut next: impl FnMut(&str) -> Result<Outputs, E>) -> Result<Outputs, E> {
    for _ in 1..pages {
        let Some(cursor) = first.next.as_deref() else { break };
        let page = next(cursor)?;
        append_outputs(&mut first, page);
    }
    Ok(first)
}

pub(super) fn read_thumbnail(client: &BoxClient, artifact: Artifact) -> (String, Version, Option<std::sync::Arc<gpui::Image>>) {
    let fetched = client.artifact_bytes(&artifact).or_else(|error| match &error {
        kuvo_box::Error::Unreachable(_) => client.artifact_bytes(&artifact),
        kuvo_box::Error::Refused(refusal) if refusal.status >= 500 => client.artifact_bytes(&artifact),
        _ => Err(error),
    });
    let image = fetched.ok().and_then(|bytes| match crate::pictures::shown(bytes) {
        crate::pictures::Read::Shown { thumb, .. } => Some(thumb),
        _ => None,
    });
    (artifact.id, artifact.latest, image)
}

pub(super) fn read_preview(client: &BoxClient, artifact: &Artifact) -> Preview {
    // For tracked files the artifact record points at Git rather than keeping a second copy.
    if artifact.gone.is_none() && artifact.latest.reason.as_deref() == Some("git") {
        return match client.read_text(&artifact.path) {
            Ok(file) if file.text => Preview::CurrentFile(file.content),
            Ok(_) => Preview::Message("A preview isn’t available for this file type.".into()),
            Err(error) => Preview::Failed(error.to_string()),
        };
    }
    let bytes = match client.artifact_bytes(artifact) {
        Ok(bytes) => bytes,
        Err(error) => return Preview::Failed(error.to_string()),
    };
    let media_type = artifact.media_type.split(';').next().unwrap_or_default();
    if (media_type.starts_with("text/") || media_type == "application/json")
        && let Ok(text) = String::from_utf8(bytes)
    {
        return Preview::Text(text);
    }
    Preview::Message("A preview isn’t available for this file type.".into())
}
