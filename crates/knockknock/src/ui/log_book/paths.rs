use std::path::Path;

use crate::core::settings::PathDisplay;

/// The text shown for a path in the log. The real path is never returned for
/// `Numbered` or `PartlyHidden`.
pub fn display(path: &Path, mode: PathDisplay, number: u64) -> String {
    match mode {
        PathDisplay::Full => path.to_string_lossy().to_string(),
        PathDisplay::Numbered => format!("File_{number}"),
        PathDisplay::PartlyHidden => {
            // Count characters, not bytes: a byte slice panics inside a
            // multi-byte character.
            let chars: Vec<char> = path.to_string_lossy().chars().collect();
            if chars.len() <= 8 {
                "***".to_string()
            } else {
                let head: String = chars[..3].iter().collect();
                let tail: String = chars[chars.len() - 5..].iter().collect();
                format!("{head}***{tail}")
            }
        }
    }
}

/// Hides the real path inside a detail string when the mode would hide it.
/// Returns the detail unchanged for `Full`, otherwise replaces the raw path
/// text when present; if the path still leaks or replacement is not possible,
/// the detail is dropped.
pub fn sanitize_detail(
    detail: &str,
    path: &Path,
    mode: PathDisplay,
    number: u64,
) -> Option<String> {
    if mode == PathDisplay::Full {
        return Some(detail.to_owned());
    }
    let raw = path.to_string_lossy();
    let shown = display(path, mode, number);
    let mut out = detail.to_owned();
    for needle in path_forms(&raw) {
        if !needle.is_empty() && out.contains(&needle) {
            out = out.replace(&needle, &shown);
        }
    }
    // A remaining file-name component still gives the path away.
    if path_leaks(&out, path) {
        None
    } else {
        Some(out)
    }
}

fn path_forms(raw: &str) -> Vec<String> {
    let mut forms = vec![raw.to_owned()];
    if raw.contains('\\') {
        forms.push(raw.replace('\\', "/"));
    }
    if raw.contains('/') {
        forms.push(raw.replace('/', "\\"));
    }
    forms
}

fn path_leaks(text: &str, path: &Path) -> bool {
    let raw = path.to_string_lossy();
    for needle in path_forms(&raw) {
        if !needle.is_empty() && text.contains(&needle) {
            return true;
        }
    }
    // The file name is the most recognizable part of a path.
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if name.len() >= 3 && text.contains(name) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn none_returns_full_path() {
        let p = Path::new("/home/user/secret.txt");
        assert_eq!(display(p, PathDisplay::Full, 1), "/home/user/secret.txt");
    }

    #[test]
    fn numbered_returns_index_label() {
        let p = Path::new("/home/user/secret.txt");
        assert_eq!(display(p, PathDisplay::Numbered, 42), "File_42");
    }

    #[test]
    fn partial_mask_short_path_returns_stars() {
        let p = Path::new("a.txt");
        assert_eq!(display(p, PathDisplay::PartlyHidden, 1), "***");
    }

    #[test]
    fn partial_mask_long_path_masks_middle() {
        let p = Path::new("/home/user/secret.txt");
        let result = display(p, PathDisplay::PartlyHidden, 0);
        assert!(result.starts_with("/ho"));
        assert!(result.contains("***"));
        assert!(result.ends_with("t.txt"));
    }

    #[test]
    fn partial_mask_never_slices_inside_a_character() {
        let p = Path::new("\u{1F600}\u{1F600}/secret/\u{1F4C4}\u{1F4C4}\u{1F4C4}");
        assert_eq!(
            display(p, PathDisplay::PartlyHidden, 0),
            "\u{1F600}\u{1F600}/***t/\u{1F4C4}\u{1F4C4}\u{1F4C4}"
        );
    }
}
