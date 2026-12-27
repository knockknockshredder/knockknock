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
        File,
        Folder,
        Globe,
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
