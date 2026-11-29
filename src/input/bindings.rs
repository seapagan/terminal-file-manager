use super::Action;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::{BTreeMap, HashMap};

/// Normalized chords; user overrides replace defaults, conflicting aliases fail.
pub struct Bindings {
    keys: HashMap<(KeyCode, KeyModifiers), Action>,
}

impl Bindings {
    /// Aligned help rows come from the effective keymap, including overrides.
    pub fn help_rows(&self) -> Vec<(String, String)> {
        self.help_entries()
            .into_iter()
            .map(|entry| (entry.keys, entry.description.into()))
            .collect()
    }

    /// Typed action rows retain identity for Help anchors and effective shortcut hints.
    pub fn help_entries(&self) -> Vec<super::HelpEntry> {
        let mut grouped = BTreeMap::<Action, Vec<String>>::new();
        for ((code, modifiers), action) in &self.keys {
            grouped
                .entry(*action)
                .or_default()
                .push(super::help::key_name(*code, *modifiers));
        }
        let mut entries: Vec<_> = grouped
            .into_iter()
            .map(|(action, mut keys)| {
                keys.sort();
                super::HelpEntry {
                    action,
                    keys: keys.join(" / "),
                    description: super::help::description(action),
                }
            })
            .collect();
        entries.sort_by_key(|entry| super::help::priority(entry.action));
        entries
    }
    /// Build and validate configurable bindings.
    ///
    /// # Errors
    /// Rejects unknown keys or two differently spelled overrides for the same chord.
    pub fn new(overrides: &BTreeMap<String, Action>) -> Result<Self, String> {
        let mut keys = HashMap::new();
        for (key, action) in DEFAULT_BINDINGS {
            keys.insert(chord(key)?, *action);
        }
        let mut assigned = HashMap::new();
        for (key, action) in overrides {
            let parsed = chord(key)?;
            if assigned.insert(parsed, key).is_some() {
                return Err(format!("conflicting keybinding: {key}"));
            }
            keys.insert(parsed, *action);
        }
        Ok(Self { keys })
    }

    /// Crossterm Shift on uppercase printable keys is normalized consistently.
    pub fn action(&self, event: KeyEvent) -> Option<Action> {
        if event.code == KeyCode::BackTab {
            return self
                .keys
                .get(&(KeyCode::Tab, event.modifiers | KeyModifiers::SHIFT))
                .copied();
        }
        let (code, mut modifiers) = normalize_chord(event.code, event.modifiers);
        if let Some(action) = self.keys.get(&(code, modifiers)) {
            return Some(*action);
        }
        if matches!(code, KeyCode::Char(_)) {
            modifiers.remove(KeyModifiers::SHIFT);
        }
        self.keys.get(&(code, modifiers)).copied()
    }
}

/// Parse documented chords without requiring terminal-specific escape encodings.
///
/// # Errors
/// Returns an actionable unknown-key or modifier error.
pub fn chord(text: &str) -> Result<(KeyCode, KeyModifiers), String> {
    let mut parts: Vec<_> = text.split('+').collect();
    let key = parts.pop().unwrap_or("");
    let modifiers = chord_modifiers(&parts, text)?;
    let code = named_key(key)
        .or_else(|| {
            let mut chars = key.chars();
            let c = chars.next()?;
            chars.next().is_none().then_some(KeyCode::Char(c))
        })
        .ok_or_else(|| format!("unknown keybinding: {text}"))?;
    if modifiers.contains(KeyModifiers::SHIFT)
        && matches!(code, KeyCode::Char(c) if !c.is_alphabetic())
    {
        return Err(format!(
            "nonportable keybinding {text}: use the produced character without Shift"
        ));
    }
    Ok(normalize_chord(code, modifiers))
}

fn chord_modifiers(parts: &[&str], text: &str) -> Result<KeyModifiers, String> {
    let mut modifiers = KeyModifiers::NONE;
    for modifier in parts {
        modifiers |= match modifier.to_ascii_lowercase().as_str() {
            "ctrl" => KeyModifiers::CONTROL,
            "alt" => KeyModifiers::ALT,
            "shift" => KeyModifiers::SHIFT,
            _ => return Err(format!("unknown modifier in keybinding: {text}")),
        };
    }
    Ok(modifiers)
}

pub(crate) fn normalize_chord(
    code: KeyCode,
    mut modifiers: KeyModifiers,
) -> (KeyCode, KeyModifiers) {
    if let KeyCode::Char(c) = code
        && c.is_ascii_alphabetic()
        && modifiers.contains(KeyModifiers::SHIFT)
    {
        // Uppercase characters also arrive without SHIFT on legacy terminals.
        modifiers.remove(KeyModifiers::SHIFT);
        return (KeyCode::Char(c.to_ascii_uppercase()), modifiers);
    }
    (code, modifiers)
}

fn named_key(key: &str) -> Option<KeyCode> {
    const NAMED_KEYS: &[(&str, KeyCode)] = &[
        ("up", KeyCode::Up),
        ("down", KeyCode::Down),
        ("left", KeyCode::Left),
        ("right", KeyCode::Right),
        ("home", KeyCode::Home),
        ("end", KeyCode::End),
        ("pageup", KeyCode::PageUp),
        ("pagedown", KeyCode::PageDown),
        ("enter", KeyCode::Enter),
        ("backspace", KeyCode::Backspace),
        ("tab", KeyCode::Tab),
        ("space", KeyCode::Char(' ')),
        ("insert", KeyCode::Insert),
        ("delete", KeyCode::Delete),
        ("esc", KeyCode::Esc),
    ];
    NAMED_KEYS
        .iter()
        .find_map(|(name, code)| name.eq_ignore_ascii_case(key).then_some(*code))
        .or_else(|| {
            key.strip_prefix('F')
                .and_then(|number| number.parse::<u8>().ok())
                .filter(|n| (1..=24).contains(n))
                .map(KeyCode::F)
        })
}

use Action::*;
const DEFAULT_BINDINGS: &[(&str, Action)] = &[
    ("y", PathCopy),
    ("Up", Up),
    ("k", Up),
    ("Down", Down),
    ("j", Down),
    ("Shift+Up", ExtendUp),
    ("Shift+Down", ExtendDown),
    ("Home", Home),
    ("End", End),
    ("PageUp", PageUp),
    ("PageDown", PageDown),
    ("Enter", Enter),
    ("Backspace", Parent),
    ("Alt+Up", Parent),
    ("Alt+Left", Back),
    ("Alt+Right", Forward),
    ("q", Quit),
    ("F10", Quit),
    ("Ctrl+c", Quit),
    ("?", Help),
    ("F1", Help),
    ("F12", Diagnostics),
    ("Alt+PageUp", DiagnosticsUp),
    ("Alt+PageDown", DiagnosticsDown),
    ("Alt+p", TogglePanes),
    ("Alt+s", ConnectSsh),
    ("Alt+m", Maximise),
    ("Tab", FocusPane),
    ("Shift+Tab", FocusPane),
    ("Ctrl+Left", SplitLeft),
    ("Ctrl+Right", SplitRight),
    ("Alt+i", ToggleSidebar),
    ("Alt+Enter", Metadata),
    ("Alt+o", Metadata),
    ("F2", Info),
    ("V", ViewOptions),
    ("Alt+v", ViewProfiles),
    ("c", Count),
    ("Esc", Cancel),
    ("Space", Mark),
    ("Insert", MarkNext),
    ("Ctrl+a", SelectAll),
    ("Ctrl+u", ClearVisible),
    ("Alt+b", PatternSelection),
    ("Alt+e", MarkExtension),
    ("Alt+Shift+e", MarkFinalExtension),
    ("/", Filter),
    ("h", Hidden),
    ("i", Ignore),
    ("r", Refresh),
    ("s", Sort),
    ("v", Reverse),
    ("g", Group),
    ("S", SortMenu),
    ("G", GroupMenu),
    ("H", HiddenMenu),
    ("I", IgnoreMenu),
    ("F3", Viewer),
    ("F4", Editor),
    ("F5", Copy),
    ("F6", Move),
    ("F7", Mkdir),
    ("Shift+F7", CreateFile),
    ("Alt+n", CreateFile),
    ("F8", Trash),
    ("Delete", Trash),
    ("Shift+Delete", Delete),
    ("Alt+c", Copy),
    ("Alt+x", Move),
    ("Alt+t", Trash),
    ("Alt+d", Delete),
    ("Alt+r", Rename),
    ("Alt+a", Attributes),
    ("Alt+h", Notifications),
    ("Shift+F9", Notifications),
    ("Alt+k", DismissToast),
    ("Ctrl+Alt+k", DismissToasts),
    ("F9", Jobs),
    ("Alt+j", Jobs),
    ("Shift+F5", CopyQuick),
    ("Shift+F6", MoveQuick),
    ("C", CopyQuick),
    ("M", MoveQuick),
    ("Shift+F8", Delete),
    ("Ctrl+l", Path),
    ("Alt+l", FullPath),
    ("z", Zoxide),
    ("Z", OppositeZoxide),
    ("Q", SaveQuit),
];
