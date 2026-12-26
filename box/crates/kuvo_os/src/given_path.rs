//! Classify paths from messages before asking the file system anything about them.
//! Windows spellings have the same meaning here even when tested on another OS.
use std::{io, path::Path};

pub const REFUSAL: &str =
    "Kuvo didn’t look up that path. Choose a file on this computer or in this project.";

pub fn wsl(host: &str) -> bool {
    host.eq_ignore_ascii_case("wsl$") || host.eq_ignore_ascii_case("wsl.localhost")
}

/// A project is a folder the person already chose, never one supplied by the same request.
pub fn check(path: &Path, project: Option<&Path>) -> io::Result<()> {
    let text = path.to_string_lossy();
    if allowed(&text, project) {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, REFUSAL))
    }
}

// DOS devices also have reserved names, even with an extension. Apply those rules to
// Windows paths only: e.g. a Unix project may have a perfectly ordinary file named aux.
fn device_name(path: &str) -> bool {
    if !cfg!(windows) && !path.contains('\\') && path.as_bytes().get(1) != Some(&b':') {
        return false;
    }
    let leaf = path
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    let name = leaf
        .split(['.', ':'])
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    if name.len() > 7 {
        return false;
    }
    let name = name.to_ascii_uppercase();
    matches!(
        name.as_str(),
        "NUL" | "CON" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
    ) || name
        .strip_prefix("COM")
        .or_else(|| name.strip_prefix("LPT"))
        .is_some_and(|digit| {
            matches!(
                digit,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn allowed(path: &str, project: Option<&Path>) -> bool {
    if device_name(path) {
        return false;
    }
    let sep = ['/', '\\'];
    let Some(rest) = path.strip_prefix(sep) else {
        return true;
    };
    if rest.starts_with("??/") || rest.starts_with(r"??\") {
        return false;
    }
    let Some(rest) = rest.strip_prefix(sep) else {
        return true;
    };
    let rest = rest.trim_start_matches(sep);
    let mut parts = rest.split(sep).filter(|s| !s.is_empty() && *s != ".");
    // A device namespace is never a share. A canonical project path can use verbatim UNC.
    if rest.starts_with("./") || rest.starts_with(r".\") {
        return false;
    }
    let mut host = parts.next().unwrap_or_default();
    if host == "?" {
        if !parts.next().is_some_and(|s| s.eq_ignore_ascii_case("UNC")) {
            return false;
        }
        host = parts.next().unwrap_or_default();
    }
    if wsl(host) {
        return true;
    }
    if host.is_empty() || matches!(host, "??" | "..") {
        return false;
    }
    let Some(root) = project else { return false };
    let root = root.to_string_lossy();
    let Some(root) = root.strip_prefix(sep).and_then(|s| s.strip_prefix(sep)) else {
        return false;
    };
    let mut base = root.split(sep).filter(|s| !s.is_empty() && *s != ".");
    let mut server = base.next().unwrap_or_default();
    if server == "?" && base.next().is_some_and(|s| s.eq_ignore_ascii_case("UNC")) {
        server = base.next().unwrap_or_default();
    }
    if !host.eq_ignore_ascii_case(server) || base.clone().next().is_none() {
        return false;
    }
    for component in base {
        if !parts
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case(component))
        {
            return false;
        }
    }
    let mut depth = 0;
    for part in parts {
        if part == ".." {
            if depth == 0 {
                return false;
            }
            depth -= 1;
        } else {
            depth += 1;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_selected_network_folder_and_local_paths_are_looked_up() {
        let project = Some(Path::new(r"\\server\work\app"));
        for path in [
            r"C:\work",
            "src/main.rs",
            "/work/doc",
            r"\\wsl$\Ubuntu\home",
            "//WSL.localhost/Ubuntu/home",
            r"\\server\work\app\doc",
            r"//SERVER/work/app/a/../b",
            r"\\?\UNC\server\work\app\file",
        ] {
            assert!(check(Path::new(path), project).is_ok(), "{path}");
        }
        for path in [
            r"C:\work\con.txt",
            "C:/work/LPT1",
            r"\\.\pipe\name",
            r"\??\C:\a",
            r"\\?\C:\a",
            r"\\server\work\apple",
            r"\\server\work\app\..\other",
            "//server/work",
            r"\/server\else",
            r"\\wsl.localhost.example\Ubuntu",
            "//other/work/app",
        ] {
            assert!(check(Path::new(path), project).is_err(), "{path}");
        }
        assert!(check(Path::new("//server/work/app"), None).is_err());
    }
}
