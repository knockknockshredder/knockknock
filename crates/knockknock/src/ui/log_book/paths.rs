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
/// Returns the detail unchanged for `Full`. Otherwise replaces the full path,
/// then drops the detail when any path-like content remains.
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
            out = out.replace(&needle, "\0");
        }
    }
    if has_path_markers(&out) || leaks_component(&out, path) {
        return None;
    }
    Some(out.replace('\0', &shown))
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

fn has_path_markers(text: &str) -> bool {
    if text.contains('/') || text.contains('\\') {
        return true;
    }
    let bytes = text.as_bytes();
    for i in 0..bytes.len().saturating_sub(1) {
        if bytes[i].is_ascii_alphabetic() && bytes[i + 1] == b':' {
            return true;
        }
    }
    false
}

fn leaks_component(text: &str, path: &Path) -> bool {
    let lower = text.to_lowercase();
    for comp in path.components() {
        let s = comp.as_os_str().to_string_lossy();
        let s = s.trim_matches(|c| c == '/' || c == '\\');
        if s.is_empty() || s == "." {
            continue;
        }
        let comp_lower = s.to_lowercase();
        let comp_lower = comp_lower.trim_end_matches(':');
        if comp_lower.is_empty() {
            continue;
        }
        if comp_lower.chars().count() <= 2 {
            if contains_word(&lower, &comp_lower) {
                return true;
            }
        } else if lower.contains(&comp_lower) {
            return true;
        }
    }
    false
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let pos = start + pos;
        let before = haystack[..pos].chars().next_back();
        let after = haystack[pos + needle.len()..].chars().next();
        let before_ok = before.map_or(true, |c| !c.is_alphanumeric());
        let after_ok = after.map_or(true, |c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        let step = needle.chars().next().map_or(1, char::len_utf8);
        start = pos + step;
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
