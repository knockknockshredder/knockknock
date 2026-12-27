//! The rules for presets. Nothing here touches a file.

use super::payload::{Item, Preset, PresetId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    /// The saved list is not open, or was refused, so nothing may change it.
    #[error("the presets are not open")]
    NotOpen,
    #[error("the name is empty")]
    NameEmpty,
    #[error("another preset has this name")]
    NameTaken,
    #[error("no such preset")]
    NoSuchPreset,
    /// Nothing changes while the app restarts with admin rights.
    #[error("the app is restarting")]
    Restarting,
}

#[derive(Default)]
pub(super) struct Presets {
    pub(super) list: Vec<Preset>,
    /// Items that left a preset, or were replaced, in order. A review asks it
    /// what was taken out since it was made, also if it was put back.
    pub(super) removed: Vec<(PresetId, Item)>,
}

impl Presets {
    pub fn create(&mut self, name: &str) -> Result<PresetId, EditError> {
        let name = self.free_name(name, None)?;
        let id = PresetId::random();
        self.list.push(Preset {
            id: id.clone(),
            name,
            items: Vec::new(),
        });
        Ok(id)
    }

    pub fn rename(&mut self, id: &PresetId, name: &str) -> Result<(), EditError> {
        let name = self.free_name(name, Some(id))?;
        self.get(id)?.name = name;
        Ok(())
    }

    pub fn remove(&mut self, id: &PresetId) -> Result<(), EditError> {
        self.get(id)?;
        self.list.retain(|preset| preset.id != *id);
        Ok(())
    }

    pub fn add(&mut self, id: &PresetId, items: Vec<Item>) -> Result<(), EditError> {
        let preset = find(&mut self.list, id)?;
        for item in items {
            match preset.items.iter_mut().find(|old| is_same(old, &item)) {
                // A path may lead to something else by now; what was added last
                // is what the user has seen.
                Some(old) if *old != item => {
                    let replaced = std::mem::replace(old, item);
                    self.removed.push((id.clone(), replaced));
                }
                Some(_) => {}
                None => preset.items.push(item),
            }
        }
        Ok(())
    }

    /// An item that is not in the preset is left out without an error.
    pub fn remove_items(&mut self, id: &PresetId, items: &[Item]) -> Result<(), EditError> {
        let preset = find(&mut self.list, id)?;
        let (gone, kept) = std::mem::take(&mut preset.items)
            .into_iter()
            .partition(|old| items.iter().any(|item| is_same(old, item)));
        preset.items = kept;
        let gone: Vec<Item> = gone;
        self.removed
            .extend(gone.into_iter().map(|item| (id.clone(), item)));
        Ok(())
    }

    fn get(&mut self, id: &PresetId) -> Result<&mut Preset, EditError> {
        find(&mut self.list, id)
    }

    /// `name` trimmed, if no preset but `own` has it. Names that differ only in
    /// upper and lower case count as the same.
    fn free_name(&self, name: &str, own: Option<&PresetId>) -> Result<String, EditError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(EditError::NameEmpty);
        }
        let taken = self.list.iter().any(|preset| {
            Some(&preset.id) != own && preset.name.to_lowercase() == name.to_lowercase()
        });
        if taken {
            return Err(EditError::NameTaken);
        }
        Ok(name.to_string())
    }
}

fn find<'a>(list: &'a mut [Preset], id: &PresetId) -> Result<&'a mut Preset, EditError> {
    list.iter_mut()
        .find(|preset| preset.id == *id)
        .ok_or(EditError::NoSuchPreset)
}

/// Whether two items name one thing in a preset, whatever their kind.
pub(super) fn is_same(a: &Item, b: &Item) -> bool {
    match (a, b) {
        (Item::Path { path: a, .. }, Item::Path { path: b, .. }) => a == b,
        _ => a == b,
    }
}
