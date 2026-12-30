//! Fonts and icons compiled into the program, so it needs nothing beside itself.
//! Geist and Geist Mono are under the SIL Open Font License (`assets/fonts/OFL.txt`).
//! Browser marks: Chrome, Firefox and Brave from Simple Icons (CC0), Edge from
//! Font Awesome Free (CC BY 4.0).

use std::borrow::Cow;

use gpui_kit::assets::{icon_assets, Assets as KitAssets};
use gpui_kit::{App, AssetSource, Result, SharedString};

icon_assets!(
    DesignIcons,
    [
        ChevronDown,
        ChevronRight,
        ChevronUp,
        Clipboard,
        File,
        Folder,
        Globe,
        House,
        Loader,
        Minus,
        Pencil,
        Plus,
        Search,
        Settings,
        Square,
        Trash,
        X,
    ]
);

const BROWSERS: [(&str, &[u8]); 4] = [
    (
        "browsers/chrome.svg",
        include_bytes!("../assets/icons/chrome.svg"),
    ),
    (
        "browsers/firefox.svg",
        include_bytes!("../assets/icons/firefox.svg"),
    ),
    (
        "browsers/edge.svg",
        include_bytes!("../assets/icons/edge.svg"),
    ),
    (
        "browsers/brave.svg",
        include_bytes!("../assets/icons/brave.svg"),
    ),
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = BROWSERS.iter().find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(*bytes)));
        }
        match DesignIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => KitAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        KitAssets.list(path)
    }
}

pub fn load_fonts(cx: &mut App) -> Result<()> {
    cx.text_system().add_fonts(vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/Geist-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Geist-Medium.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Geist-SemiBold.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Geist-Bold.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/GeistMono-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/GeistMono-Medium.ttf")),
    ])
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn icon_paths(folder: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                icon_paths(&path, found);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let source = std::fs::read_to_string(&path).unwrap();
                found.extend(
                    source
                        .split('"')
                        .filter(|text| text.starts_with("icons/") && text.ends_with(".svg"))
                        .map(str::to_owned),
                );
            }
        }
    }

    /// The kit draws nothing, without an error, for an icon that is not
    /// compiled in.
    #[test]
    fn every_icon_named_in_the_source_is_compiled_in() {
        let mut found = Vec::new();
        icon_paths(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui"),
            &mut found,
        );
        assert!(!found.is_empty());
        for path in found {
            assert!(
                matches!(Assets.load(&path), Ok(Some(_))),
                "{path} is not compiled in"
            );
        }
    }
}
