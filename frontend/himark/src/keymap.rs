// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::collections::HashMap;
use std::sync::Arc;

use imba::event::{Key, Modifiers};
use imba::store::Store;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Chord {
    key: Key,
    mods: Modifiers,
}

impl Chord {
    fn of(key: Key, mods: Modifiers) -> Self {
        let key = match key {
            Key::Char(c) => Key::Char(c.to_ascii_lowercase()),
            key => key,
        };
        Self { key, mods }
    }

    fn display(&self, style: ChordStyle) -> String {
        match style {
            ChordStyle::MacGlyphs => self.display_mac(),
            ChordStyle::PcText => self.display_pc(),
        }
    }

    fn display_mac(&self) -> String {
        let mut out = String::new();
        if self.mods.control {
            out.push('⌃');
        }
        if self.mods.alt {
            out.push('⌥');
        }
        if self.mods.shift {
            out.push('⇧');
        }
        if self.mods.command {
            out.push('⌘');
        }
        match self.key {
            Key::Backspace => out.push('⌫'),
            Key::Enter => out.push('⏎'),
            Key::Left => out.push('←'),
            Key::Right => out.push('→'),
            Key::Up => out.push('↑'),
            Key::Down => out.push('↓'),
            Key::Escape => out.push('⎋'),
            Key::Tab => out.push('⇥'),
            Key::Home => out.push('↖'),
            Key::End => out.push('↘'),
            Key::PageUp => out.push('⇞'),
            Key::PageDown => out.push('⇟'),
            Key::Delete => out.push('⌦'),
            Key::F(n) => out.push_str(&format!("F{n}")),
            Key::Char(' ') => out.push_str("Space"),
            Key::Char(c) => out.push(c.to_ascii_uppercase()),
        }
        out
    }

    fn display_pc(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.mods.control {
            parts.push("Ctrl".into());
        }
        if self.mods.alt {
            parts.push("Alt".into());
        }
        if self.mods.shift {
            parts.push("Shift".into());
        }
        if self.mods.command {
            parts.push("Super".into());
        }
        parts.push(match self.key {
            Key::Backspace => "Backspace".into(),
            Key::Enter => "Enter".into(),
            Key::Left => "Left".into(),
            Key::Right => "Right".into(),
            Key::Up => "Up".into(),
            Key::Down => "Down".into(),
            Key::Escape => "Esc".into(),
            Key::Tab => "Tab".into(),
            Key::Home => "Home".into(),
            Key::End => "End".into(),
            Key::PageUp => "PgUp".into(),
            Key::PageDown => "PgDn".into(),
            Key::Delete => "Del".into(),
            Key::F(n) => format!("F{n}"),
            Key::Char(' ') => "Space".into(),
            Key::Char(c) => c.to_ascii_uppercase().to_string(),
        });
        parts.join("+")
    }

    fn parse(chord: &str) -> Result<Self, String> {
        let mut mods = Modifiers::default();
        let mut key = None;
        let segments: Vec<&str> = chord.split('-').collect();

        for (index, segment) in segments.iter().enumerate() {
            let last = index + 1 == segments.len();
            let lower = segment.to_ascii_lowercase();
            match (last, lower.as_str()) {
                (false, "cmd") => mods.command = true,
                (false, "ctrl") => mods.control = true,
                (false, "alt") => mods.alt = true,
                (false, "shift") => mods.shift = true,
                (false, other) => {
                    return Err(format!("'{chord}': unknown modifier '{other}'"));
                }
                (true, name) => key = Some(Self::key_name(chord, name)?),
            }
        }
        let key = key.ok_or_else(|| format!("'{chord}': no key"))?;
        Ok(Self { key, mods })
    }

    fn key_name(chord: &str, name: &str) -> Result<Key, String> {
        let mut chars = name.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            return Ok(Key::Char(c.to_ascii_lowercase()));
        }
        Ok(match name {
            "enter" => Key::Enter,
            "tab" => Key::Tab,
            "escape" => Key::Escape,
            "backspace" => Key::Backspace,
            "delete" => Key::Delete,
            "space" => Key::Char(' '),
            // A chord splits at `-`, so the key itself needs a name.
            "minus" => Key::Char('-'),
            "up" => Key::Up,
            "down" => Key::Down,
            "left" => Key::Left,
            "right" => Key::Right,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" => Key::PageUp,
            "pagedown" => Key::PageDown,
            _ => match name.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
                Some(n @ 1..=12) => Key::F(n),
                _ => return Err(format!("'{chord}': unknown key '{name}'")),
            },
        })
    }
}

/// How a chord prints back to the user: the macOS glyph string
/// (`⇧⌘T`) or the PC text form (`Ctrl+Shift+T`). Each embedded
/// keymap names its own; a parsed one takes the platform's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChordStyle {
    MacGlyphs,
    PcText,
}

impl ChordStyle {
    /// The build platform's style: glyphs on Apple hosts and the web
    /// build (whose default keymap is the macOS map), text elsewhere.
    pub fn native() -> Self {
        match cfg!(any(
            target_os = "macos",
            target_os = "ios",
            target_family = "wasm"
        )) {
            true => ChordStyle::MacGlyphs,
            false => ChordStyle::PcText,
        }
    }
}

#[derive(Clone)]
pub struct Keymap {
    bindings: HashMap<Chord, Arc<str>>,
    style: ChordStyle,
}

impl Keymap {
    /// The embedded macOS keymap — command-key chords, and the
    /// engine's fallback when no shell installed a map (the C shells
    /// are AppKit/UIKit and say nothing).
    pub fn macos() -> Self {
        static MACOS: std::sync::OnceLock<Keymap> = std::sync::OnceLock::new();
        MACOS
            .get_or_init(|| Self {
                style: ChordStyle::MacGlyphs,
                ..Self::from_json(include_str!("../assets/keymap-macos.json"))
                    .expect("the embedded macOS keymap must parse")
            })
            .clone()
    }

    /// The embedded Linux keymap — control-key chords (Super belongs
    /// to the window manager), PC movement anchors (ctrl-arrows for
    /// words, Home/End family for lines and the document).
    pub fn linux() -> Self {
        static LINUX: std::sync::OnceLock<Keymap> = std::sync::OnceLock::new();
        LINUX
            .get_or_init(|| Self {
                style: ChordStyle::PcText,
                ..Self::from_json(include_str!("../assets/keymap-linux.json"))
                    .expect("the embedded Linux keymap must parse")
            })
            .clone()
    }

    /// The build platform's embedded keymap — what a shell that runs
    /// on more than one platform installs at boot. The web build
    /// keeps the macOS map until its shell says otherwise.
    pub fn native() -> Self {
        match ChordStyle::native() {
            ChordStyle::MacGlyphs => Self::macos(),
            ChordStyle::PcText => Self::linux(),
        }
    }

    pub fn from_json(json: &str) -> Result<Self, String> {
        let raw: HashMap<String, String> =
            serde_json::from_str(json).map_err(|error| error.to_string())?;
        let mut bindings = HashMap::with_capacity(raw.len());
        for (chord, id) in raw {
            bindings.insert(Chord::parse(&chord)?, Arc::from(id.as_str()));
        }
        Ok(Self {
            bindings,
            style: ChordStyle::native(),
        })
    }

    pub fn command(&self, key: Key, mods: Modifiers) -> Option<&str> {
        self.bindings
            .get(&Chord::of(key, mods))
            .map(|id| id.as_ref())
    }

    fn binding(&self, key: Key, mods: Modifiers) -> Option<Arc<str>> {
        self.bindings.get(&Chord::of(key, mods)).cloned()
    }

    pub fn shortcut(&self, id: &str) -> Option<String> {
        self.bindings
            .iter()
            .find(|(_, held)| held.as_ref() == id)
            .map(|(chord, _)| chord.display(self.style))
    }

    pub fn shortcuts_by_id(&self) -> std::collections::HashMap<Arc<str>, String> {
        self.bindings
            .iter()
            .map(|(chord, id)| (Arc::clone(id), chord.display(self.style)))
            .collect()
    }
}

/// The keymap's doors — the map itself is a `Registry` field.
pub struct Keymaps;

impl Keymaps {
    pub fn set(store: &mut Store, keymap: Keymap) {
        crate::registry::Registry::update(store, |registry| registry.keymap = Some(keymap));
    }

    pub fn of(store: &Store) -> Keymap {
        crate::registry::Registry::of(store)
            .and_then(|registry| registry.keymap.clone())
            .unwrap_or_else(Keymap::macos)
    }

    pub fn binding_of(store: &Store, key: Key, mods: Modifiers) -> Option<Arc<str>> {
        match crate::registry::Registry::of(store).and_then(|registry| registry.keymap.as_ref()) {
            Some(keymap) => keymap.binding(key, mods),
            None => {
                static FALLBACK: std::sync::OnceLock<Keymap> = std::sync::OnceLock::new();
                FALLBACK.get_or_init(Keymap::macos).binding(key, mods)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grammar_parses_and_normalizes() {
        let chord = |s: &str| Chord::parse(s).expect(s);
        assert_eq!(
            chord("cmd-shift-t"),
            Chord {
                key: Key::Char('t'),
                mods: Modifiers {
                    command: true,
                    shift: true,
                    ..Default::default()
                }
            }
        );
        assert_eq!(
            chord("CMD-Shift-T"),
            chord("cmd-shift-t"),
            "case-insensitive"
        );
        assert_eq!(
            chord("shift-cmd-t"),
            chord("cmd-shift-t"),
            "order-insensitive"
        );
        assert_eq!(chord("ctrl-alt-left").key, Key::Left);
        assert_eq!(chord("f5").key, Key::F(5));
        assert_eq!(chord("cmd-[").key, Key::Char('['));
        assert_eq!(chord("cmd-minus").key, Key::Char('-'));
        assert_eq!(chord("escape").key, Key::Escape);

        assert!(Chord::parse("cmd-meta-t").unwrap_err().contains("meta"));
        assert!(Chord::parse("cmd-f13").unwrap_err().contains("f13"));
        assert!(Chord::parse("").unwrap_err().contains("no key") || Chord::parse("").is_err());
    }

    #[test]
    fn lookups_normalize_char_case() {
        let keymap = Keymap::from_json(r#"{ "cmd-shift-z": "editor.redo" }"#).expect("parses");
        let mods = Modifiers {
            command: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(keymap.command(Key::Char('z'), mods), Some("editor.redo"));
        assert_eq!(
            keymap.command(Key::Char('Z'), mods),
            Some("editor.redo"),
            "shells disagree on case under shift — both forms hit"
        );
        assert_eq!(keymap.command(Key::Char('z'), Modifiers::default()), None);
    }

    #[test]
    fn the_embedded_keymaps_parse() {
        let command = Modifiers {
            command: true,
            ..Default::default()
        };
        let control = Modifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(
            Keymap::macos().command(Key::Char('z'), command),
            Some("editor.undo")
        );
        assert_eq!(
            Keymap::linux().command(Key::Char('z'), control),
            Some("editor.undo")
        );
        assert_eq!(
            Keymap::linux().command(Key::Char('z'), command),
            None,
            "the Linux map binds nothing to Super — the window manager owns it"
        );
    }

    #[test]
    fn each_keymap_displays_in_its_own_style() {
        assert_eq!(
            Keymap::macos().shortcut("editor.redo").as_deref(),
            Some("⇧⌘Z")
        );
        assert_eq!(
            Keymap::linux().shortcut("editor.redo").as_deref(),
            Some("Ctrl+Shift+Z")
        );
    }
}
