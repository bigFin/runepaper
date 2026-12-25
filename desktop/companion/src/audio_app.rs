// SPDX-License-Identifier: GPL-3.0-only
//! Discover playback streams without opening an audio capture device.
use crate::settings::Settings;
use papertoy_profile_store::{AudioMode, validate_audio_app};
use rune::{El, LiveRegion, TextEdit, Tx, col, row, text, tok::space};
use rune_kit::{Button, Kit, TextInput};
use std::{
    collections::BTreeSet,
    process::Command,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

pub fn name(mode: AudioMode, edit: &TextEdit) -> Option<String> {
    (mode == AudioMode::SystemPlayback && !edit.text.is_empty()).then(|| edit.text.clone())
}

fn parse(bytes: &[u8]) -> Result<Vec<String>, serde_json::Error> {
    let nodes: Vec<serde_json::Value> = serde_json::from_slice(bytes)?;
    let mut names = BTreeSet::new();
    for node in nodes {
        if node["type"].as_str() != Some("PipeWire:Interface:Node") {
            continue;
        }
        let props = &node["info"]["props"];
        if props["media.class"].as_str() != Some("Stream/Output/Audio") {
            continue;
        }
        if let Some(name) = [
            "application.name",
            "application.process.binary",
            "node.name",
        ]
        .into_iter()
        .filter_map(|key| props[key].as_str())
        .find(|name| validate_audio_app(AudioMode::SystemPlayback, Some(name)).is_ok())
        {
            names.insert(name.to_owned());
        }
    }
    Ok(names.into_iter().collect())
}

pub fn discover(deadline: Instant, cancelled: &AtomicBool) -> Result<Vec<String>, String> {
    let mut cmd = Command::new("pw-dump");
    cmd.arg("Node");
    crate::native::protect_child(&mut cmd);
    let reply = crate::validator::bounded(cmd, &[], deadline, 2 * 1024 * 1024, Some(cancelled))
        .map_err(|e| format!("Could not discover playback apps: {e}. Enter a name manually."))?;
    if !reply.status.success() {
        return Err("PipeWire discovery failed. Enter a name manually.".into());
    }
    parse(&reply.stdout)
        .map_err(|_| "PipeWire returned invalid data. Enter a name manually.".into())
}

#[derive(Default)]
pub struct Discovery {
    names: Vec<String>,
    notice: String,
    pending: bool,
}

impl Discovery {
    pub fn finish(&mut self, result: Result<Vec<String>, String>) {
        self.pending = false;
        match result {
            Ok(names) => {
                self.notice = if names.is_empty() {
                    "No playback streams found. Start playback and refresh, or enter a name manually.".into()
                } else {
                    String::new()
                };
                self.names = names;
            }
            Err(why) => {
                self.names.clear();
                self.notice = why;
            }
        }
    }
}

fn refresh(s: &mut Settings) {
    if s.audio_apps.pending {
        return;
    }
    s.audio_apps.pending = s.validator.as_ref().is_some_and(|worker| {
        worker
            .try_send(crate::validator::Request::DiscoverAudioApps(
                Instant::now() + Duration::from_secs(2),
            ))
            .is_ok()
    });
    s.audio_apps.notice = if s.audio_apps.pending {
        "Looking for playback apps…"
    } else {
        "Discovery worker is busy. Try again or enter a name manually."
    }
    .into();
}

pub fn picker(
    s: &Settings,
    k: &Kit,
    key: &str,
    value: &TextEdit,
    access: impl Fn(&mut Settings) -> &mut TextEdit + Clone + 'static,
    changed: impl Fn(&mut Settings) + Clone + 'static,
) -> El {
    let accessor = access.clone();
    let changed_text = changed.clone();
    let mut buttons = row().gap(space::S1).flex_wrap().child(
        Button::new("Discover live apps")
            .disabled(s.audio_apps.pending)
            .on_press(refresh)
            .build(k)
            .key(format!("{key}-refresh"))
            .press_on_return(),
    );
    for (label, name) in std::iter::once(("Clear".to_owned(), String::new())).chain(
        s.audio_apps
            .names
            .iter()
            .map(|name| (format!("Use {name}"), name.clone())),
    ) {
        let access = access.clone();
        let changed = changed.clone();
        buttons = buttons.child(
            Button::new(&label)
                .on_press(move |s: &mut Settings| {
                    *access(s) = TextEdit::new(name.clone());
                    changed(s);
                })
                .build(k)
                .key(format!("{key}-{label}"))
                .press_on_return(),
        );
    }
    col()
        .gap(space::S1)
        .child(
            TextInput::new(value)
                .label("Playback app name")
                .placeholder("All apps when blank")
                .on_edit(accessor)
                .on_change(move |s: &mut Settings, _: &mut Tx| changed_text(s))
                .build(k)
                .key(format!("{key}-name")),
        )
        .child(buttons)
        .child(
            text(&s.audio_apps.notice)
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap()
                .live_region(LiveRegion::Polite),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_nodes_only_with_preferred_names_and_fallbacks() {
        let dump = br#"[
          {"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Stream/Output/Audio","application.name":"Zulu","application.process.binary":"ignored"}}},
          {"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Stream/Output/Audio","application.name":"\n","application.process.binary":"Alpha"}}},
          {"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Stream/Output/Audio","node.name":"Zulu"}}},
          {"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Stream/Output/Audio","node.name":"Beta"}}},
          {"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Stream/Input/Audio","application.name":"Microphone"}}},
          {"type":"PipeWire:Interface:Port","info":{"props":{"media.class":"Stream/Output/Audio","application.name":"Not a node"}}}
        ]"#;
        assert_eq!(parse(dump).unwrap(), ["Alpha", "Beta", "Zulu"]);
        assert!(parse(b"not-json").is_err());
        assert!(parse(b"[]").unwrap().is_empty());
    }

    #[test]
    fn pre_cancelled_discovery_does_not_need_pipewire() {
        let why = discover(Instant::now(), &AtomicBool::new(true)).unwrap_err();
        assert!(why.contains("cancelled") && why.contains("manually"));
    }
}
