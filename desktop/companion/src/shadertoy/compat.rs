// SPDX-License-Identifier: GPL-3.0-only
use crate::bundle;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

pub const VIEW: &str = "https://www.shadertoy.com/view/";
const DEFAULT_LICENSE: &str =
    "CC BY-NC-SA 3.0 (Shadertoy default) — https://creativecommons.org/licenses/by-nc-sa/3.0/";

pub fn valid_id(id: &str) -> bool {
    id.len() == 6 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

#[derive(Debug, PartialEq)]
pub enum Query<'a> {
    Keyword,
    Direct(&'a str),
    TryId(&'a str),
}

pub fn classify(query: &str) -> Result<Query<'_>, &'static str> {
    if let Some(id) = query.strip_prefix("id:") {
        if valid_id(id) {
            return Ok(Query::Direct(id));
        }
    } else if let Some(id) = query.strip_prefix(VIEW) {
        let id = id.split(['?', '#']).next().unwrap().trim_end_matches('/');
        if valid_id(id) {
            return Ok(Query::Direct(id));
        }
    } else if valid_id(query) && !query.bytes().all(|b| b.is_ascii_lowercase()) {
        return Ok(Query::TryId(query));
    } else if !query.contains("://") && !matches!(query, "." | "..") {
        return Ok(Query::Keyword);
    }
    Err("Enter a keyword, id:Abc123 or https://www.shadertoy.com/view/ URL.")
}

#[derive(Deserialize)]
struct Info {
    id: String,
    name: String,
    username: String,
    license: Option<String>,
}
#[derive(Deserialize, Default)]
struct Sampler {
    filter: Option<String>,
    wrap: Option<String>,
    #[serde(default)]
    vflip: serde_json::Value,
}
#[derive(Deserialize)]
struct Output {
    id: serde_json::Value,
    #[serde(default = "default_output_channel")]
    channel: serde_json::Value,
}
fn default_output_channel() -> serde_json::Value {
    0.into()
}
#[derive(Deserialize)]
struct Input {
    #[serde(default, rename = "ctype", alias = "type")]
    kind: String,
    #[serde(default)]
    id: serde_json::Value,
    #[serde(default, alias = "filepath")]
    src: String,
    channel: Option<u8>,
    #[serde(default)]
    sampler: Sampler,
}
#[derive(Deserialize)]
struct Pass {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    name: String,
    inputs: Vec<Input>,
    #[serde(default)]
    outputs: Vec<Output>,
    code: String,
}
#[derive(Deserialize)]
struct Shader {
    info: Info,
    renderpass: Vec<Pass>,
    license: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum Artifact {
    Glsl(Arc<str>),
    Bundle { bytes: Arc<[u8]>, summary: String },
}
impl Artifact {
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Glsl(s) => s.as_bytes(),
            Self::Bundle { bytes, .. } => bytes,
        }
    }
    pub fn shared(&self) -> Arc<[u8]> {
        match self {
            Self::Glsl(s) => Arc::from(s.as_bytes()),
            Self::Bundle { bytes, .. } => bytes.clone(),
        }
    }
}
pub struct Card {
    pub id: String,
    pub title: String,
    pub author: String,
    pub license: String,
    pub badge: String,
    pub artifact: Option<Artifact>,
}

fn media_id(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => value.as_u64().map(|n| n.to_string()),
    }
}

// Exact Shadertoy 2D media paths only. Do not fetch URLs or infer noise
// from a substring of an arbitrary external filename.
fn noise(input: &Input) -> Option<&'static str> {
    let key = if input.src.is_empty() {
        input.id.as_str()?
    } else {
        input
            .src
            .strip_prefix("https://www.shadertoy.com")
            .filter(|p| p.starts_with("/media/a/"))
            .unwrap_or(&input.src)
    };
    Some(match key {
        "/media/a/f735bee5b64ef98879dc618b016ecf7939a5756040c2cde21ccb15e69a6e1cfb.png"
        | "Xsf3zn"
        | "noise"
        | "noise-rgba-256" => "noise-rgba-256",
        "/media/a/0c7bf5fe9462d5bffbd11126e82908e39be3ce56220d900f633d58fb432e56f5.png"
        | "noise-gray-256" => "noise-gray-256",
        "/media/a/3083c722c0c738cad0f468383167a0d246f91af2bfa373e9c5c094fb8c8413e0.png"
        | "noise-rgba-64" => "noise-rgba-64",
        _ => return None,
    })
}
fn graph(passes: &[Pass], header: &str) -> Result<(Arc<[u8]>, String), String> {
    let mut outputs = BTreeMap::new();
    let mut buffers = BTreeMap::new();
    let mut image = None;
    let mut common = None;
    for p in passes {
        match p.kind.as_str() {
            "image" if image.is_none() => image = Some(p),
            "common" if common.is_none() && p.inputs.is_empty() => common = Some(p.code.clone()),
            "common" => return Err("duplicate Common or Common inputs".into()),
            "buffer" => {
                let [output] = p.outputs.as_slice() else {
                    return Err("buffer needs one output ID".into());
                };
                let key = media_id(&output.id).ok_or("invalid buffer output ID")?;
                let named = p
                    .name
                    .strip_prefix("Buffer ")
                    .filter(|id| matches!(*id, "A" | "B" | "C" | "D"));
                let canonical = match key.as_str() {
                    "257" | "4dXGR8" => Some("A"),
                    "258" | "XsXGR8" => Some("B"),
                    "259" | "4sXGR8" => Some("C"),
                    "260" | "XdfGR8" => Some("D"),
                    _ => None,
                };
                let id = match (named, canonical) {
                    (Some(a), Some(b)) if a != b => {
                        return Err("ambiguous buffer name and output ID".into());
                    }
                    (Some(id), _) | (_, Some(id)) => id,
                    _ => return Err("cannot identify Buffer A–D".into()),
                };
                if outputs.insert(key, id).is_some() || buffers.insert(id, p).is_some() {
                    return Err("duplicate buffer or output ID".into());
                }
            }
            "cubemap" => return Err("cubemap pass".into()),
            "sound" => return Err("Sound pass".into()),
            _ => return Err("pass layout".into()),
        }
    }
    let image = image.ok_or("missing Image")?;
    if passes
        .iter()
        .any(|p| p.kind != "common" && p.code.trim().is_empty())
    {
        return Err("empty pass".into());
    }
    let mut substitute = false;
    let mut channels = |p: &Pass| -> Result<Vec<bundle::Channel>, String> {
        p.inputs
            .iter()
            .map(|i| {
                let source =
                    match i.kind.as_str() {
                        "buffer" => {
                            let key = media_id(&i.id).ok_or("missing buffer input ID")?;
                            format!(
                                "buffer:{}",
                                outputs.get(&key).ok_or("unknown buffer input ID")?
                            )
                        }
                        "music" | "musicstream" | "mic" => "audio".into(),
                        "texture" => {
                            substitute = true;
                            noise(i).ok_or("external image texture")?.into()
                        }
                        kind @ ("cubemap" | "keyboard" | "webcam" | "video" | "volume"
                        | "volume3d") => return Err(format!("{kind} input")),
                        _ => return Err("unknown input".into()),
                    };
                let vflip = match &i.sampler.vflip {
                    serde_json::Value::Null => false,
                    serde_json::Value::Bool(b) => *b,
                    serde_json::Value::String(s) if s == "true" || s == "false" => s == "true",
                    _ => return Err("invalid vflip".into()),
                };
                if i.kind == "buffer" && vflip {
                    return Err("flipped buffer input".into());
                }
                Ok(bundle::Channel {
                    slot: i.channel.ok_or("missing channel slot")?,
                    source,
                    filter: i.sampler.filter.clone().unwrap_or_else(|| "linear".into()),
                    wrap: i.sampler.wrap.clone(),
                    vflip,
                })
            })
            .collect()
    };
    let mut passes_out = Vec::new();
    for (id, p) in buffers {
        passes_out.push(bundle::Buffer {
            id: id.into(),
            source: p.code.clone(),
            channels: channels(p)?,
        });
    }
    let manifest = bundle::Manifest {
        version: 1,
        common,
        image: bundle::Pass {
            source: format!("{header}{}", image.code),
            channels: channels(image)?,
        },
        buffers: passes_out,
        assets: vec![],
    };
    let info = manifest.check(0).map_err(|e| e.to_string())?;
    let bytes = manifest.encode(&[]).map_err(|e| e.to_string())?;
    let mut summary = format!("Bundle · {} buffers · {} assets", info.buffers, info.assets);
    if substitute {
        summary.push_str(" · Uses PaperToy noise substitute")
    }
    if info.audio {
        summary.push_str(" · Audio texture (silent until audio enabled)")
    }
    if let Some(limit) = passes.iter().find_map(|p| limited(&p.code)) {
        summary.push_str(" · ");
        summary.push_str(limit)
    }
    Ok((bytes.into(), summary))
}

fn clean(s: &str) -> String {
    // Never allow metadata to start a new line or splice the next one.
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(
            |c: char| {
                c.is_control()
                    || c == '\\'
                    || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            },
            " ",
        )
        .trim()
        .to_owned()
}

fn limited(source: &str) -> Option<&'static str> {
    let (mut mouse, mut date) = (false, false);
    let mut rest = source;
    while !rest.is_empty() {
        if let Some(line) = rest.strip_prefix("//") {
            rest = line.split_once(['\n', '\r']).map_or("", |(_, r)| r);
        } else if let Some(block) = rest.strip_prefix("/*") {
            rest = block.split_once("*/").map_or("", |(_, r)| r);
        } else {
            let token = rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
            match &rest[..rest.len() - token.len()] {
                "iMouse" => mouse = true,
                "iDate" => date = true,
                _ => (),
            }
            rest = if token.len() == rest.len() {
                &rest[rest.chars().next().unwrap().len_utf8()..]
            } else {
                token
            };
        }
    }
    match (mouse, date) {
        (true, true) => Some("Limited: mouse and date"),
        (true, false) => Some("Limited: mouse"),
        (false, true) => Some("Limited: date"),
        _ => None,
    }
}

pub fn parse(value: serde_json::Value, expected: &str) -> Result<Card, &'static str> {
    let Shader {
        info,
        renderpass,
        license,
    } = serde_json::from_value(value).map_err(|_| "Malformed shader detail.")?;
    if !valid_id(&info.id) || info.id != expected {
        return Err("Unexpected shader ID.");
    }
    if info.name.len() > 512
        || info.username.len() > 256
        || info
            .license
            .as_ref()
            .or(license.as_ref())
            .is_some_and(|s| s.len() > 4096)
    {
        return Err("Shader attribution too long.");
    }
    let mut card = Card {
        id: info.id,
        title: clean(&info.name),
        author: clean(&info.username),
        license: info
            .license
            .or(license)
            .map(|s| clean(&s))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_LICENSE.into()),
        badge: "Unsupported pass layout".into(),
        artifact: None,
    };
    if card.title.is_empty() || card.author.is_empty() {
        return Err("Missing shader attribution.");
    }
    // Older details omit channel for the sole output. Never silently
    // discard an additional output, even for a standalone Image.
    if renderpass
        .iter()
        .any(|p| p.outputs.len() > 1 || p.outputs.iter().any(|o| o.channel.as_u64() != Some(0)))
    {
        card.badge = "Unsupported: only a single output on channel 0 is supported".into();
        return Ok(card);
    }
    let mut source = format!(
        "// Title: {}\n// Author: {}\n// Source: {VIEW}{}\n// License: {}\n",
        card.title, card.author, card.id, card.license
    );
    if renderpass
        .iter()
        .any(|p| !p.inputs.is_empty() || !matches!(p.kind.as_str(), "common" | "image"))
    {
        match graph(&renderpass, &source) {
            Ok((bytes, summary)) => {
                card.badge = summary.clone();
                card.artifact = Some(Artifact::Bundle { bytes, summary });
            }
            Err(reason) => card.badge = format!("Unsupported: {reason}"),
        }
        return Ok(card);
    }
    let mut common = None;
    let mut image = None;
    for p in &renderpass {
        match p.kind.as_str() {
            "image" if image.is_none() => image = Some(&p.code),
            "common" if common.is_none() => common = Some(&p.code),
            _ => return Ok(card),
        }
    }
    let Some(image) = image else { return Ok(card) };
    if image.trim().is_empty() || renderpass.iter().any(|p| p.code.contains('\0')) {
        card.badge = "Empty or invalid GLSL".into();
        return Ok(card);
    }
    if let Some(common) = common.filter(|code| !code.trim().is_empty()) {
        source.push_str("// Adaptation: Common and Image combined for PaperToy.\n");
        source.push_str(common);
        source.push('\n');
    }
    source.push_str(image);
    if source.len() > crate::validator::MAX_SOURCE {
        card.badge = "Exceeds 1 MiB".into();
        return Ok(card);
    }
    card.badge = limited(&source).unwrap_or("Likely compatible").into();
    card.artifact = Some(Artifact::Glsl(Arc::from(source)));
    Ok(card)
}

impl Card {
    pub fn save(&self, root: &Path) -> io::Result<PathBuf> {
        let artifact = self
            .artifact
            .as_ref()
            .ok_or_else(|| io::Error::other("Unsupported shader"))?;
        let title: String = self
            .title
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    ' '
                }
            })
            .collect();
        let title = title.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
        let title = title[..title.len().min(64)].trim_end();
        let title = if title.is_empty() { "Shader" } else { title };
        for i in 1..=999 {
            let suffix = if i == 1 {
                String::new()
            } else {
                format!("-{i}")
            };
            let stem = format!("{title} - {}{suffix}", self.id);
            let (ext, result) = match artifact {
                Artifact::Glsl(source) => ("glsl", crate::editor::create(root, &stem, source)),
                Artifact::Bundle { bytes, .. } => {
                    ("ptbundle", crate::editor::create_bundle(root, &stem, bytes))
                }
            };
            match result {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
                Ok(()) => return Ok(root.join(format!("{stem}.{ext}"))),
            }
        }
        Err(io::Error::other("Too many copies in this folder"))
    }
}

#[cfg(test)]
impl Card {
    fn text(&self) -> Option<&str> {
        match self.artifact.as_ref()? {
            Artifact::Glsl(s) => Some(s),
            _ => None,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn pass(kind: &str, code: &str) -> Value {
        json!({"type":kind,"name":"Image","inputs":[],"code":code})
    }
    fn card(passes: Value) -> Card {
        parse(json!({"info":{"id":"aZ0b12","name":"../Storm\n// ☂","username":"User\r\n#define bad\\"},"renderpass":passes}),"aZ0b12").unwrap()
    }
    #[test]
    fn blank_common_is_identical_to_image_alone_in_either_order() {
        let image = pass("image", "// notice\r\nvoid mainImage() {}");
        let alone = card(json!([image]));
        for blank in ["", " \r\n\t "] {
            let common = pass("common", blank);
            for passes in [json!([common, image]), json!([image, common])] {
                assert_eq!(card(passes).text(), alone.text());
            }
        }
        assert!(
            card(json!([image, pass("common", "\0")]))
                .artifact
                .is_none()
        );
        assert!(
            card(json!([pass("common", "valid"), pass("image", " \n")]))
                .artifact
                .is_none()
        );
    }
    #[test]
    fn attribution_removes_bidi_controls() {
        for c in [
            '\u{061c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}',
        ] {
            assert_eq!(clean(&format!("a{c}b")), "a b");
        }
    }
    #[test]
    fn exact_attribution_and_merge_preserve_notices() {
        let image = "// Copyright me\r\nvoid mainImage() {}\n";
        let a = card(json!([pass("image", image)]));
        assert_eq!(a.badge, "Likely compatible");
        let header = format!(
            "// Title: ../Storm // ☂\n// Author: User #define bad\n// Source: {VIEW}aZ0b12\n// License: {DEFAULT_LICENSE}\n"
        );
        assert_eq!(a.text().unwrap(), format!("{header}{image}"));
        let b = card(json!([
            pass("image", image),
            pass("common", "// license\nfloat x;")
        ]));
        assert_eq!(
            b.text().unwrap(),
            format!(
                "{header}// Adaptation: Common and Image combined for PaperToy.\n// license\nfloat x;\n{image}"
            )
        );
    }
    #[test]
    fn only_tokens_outside_comments_count() {
        for (src, expected) in [
            (
                "// iMouse\n/* iDate */ iMouseX + _iDate + aiMouse",
                "Likely compatible",
            ),
            ("iMouse.xy // iDate", "Limited: mouse"),
            ("/* iMouse */iDate.x", "Limited: date"),
            ("iDate+iMouse", "Limited: mouse and date"),
        ] {
            assert_eq!(card(json!([pass("image", src)])).badge, expected);
        }
    }
    #[test]
    fn pass_types_not_names_and_all_channels_fail_closed() {
        let image = pass("image", "a");
        for (kind, name, reason) in [
            (
                "buffer",
                "Buffer A",
                "Unsupported: buffer needs one output ID",
            ),
            ("cubemap", "Cube A", "Unsupported: cubemap pass"),
            ("sound", "Image", "Unsupported: Sound pass"),
            ("unknown", "Image", "Unsupported: pass layout"),
        ] {
            let mut extra = pass(kind, "x");
            extra["name"] = json!(name);
            let c = card(json!([image, extra]));
            assert_eq!(c.badge, reason);
            assert!(c.artifact.is_none());
        }
        for kind in [
            "texture",
            "cubemap",
            "volume",
            "keyboard",
            "webcam",
            "video",
            "music",
            "musicstream",
            "mic",
            "other",
        ] {
            let mut p = pass("common", "c");
            p["inputs"] = json!([{"ctype":kind}]);
            let c = card(json!([image, p]));
            assert!(c.artifact.is_none());
            if matches!(kind, "music" | "musicstream" | "mic") {
                assert_eq!(c.badge, "Unsupported: duplicate Common or Common inputs")
            }
        }
        for passes in [
            json!([]),
            json!([image, image]),
            json!([pass("common", "c")]),
            json!([pass("image", "\0")]),
            json!([pass("image", "  ")]),
            json!([pass("image", &"a".repeat(crate::validator::MAX_SOURCE))]),
        ] {
            assert!(card(passes).artifact.is_none())
        }
        assert!(parse(json!({"info":{},"renderpass":[{}]}), "aZ0b12").is_err());
    }
    #[test]
    fn buffer_names_must_agree_with_output_ids_and_single_channel_zero() {
        let mut image = pass("image", "draw");
        let mut buffer = json!({"name":"Buffer A","type":"buffer","code":"draw","inputs":[],"outputs":[{"id":258,"channel":0}]});
        for id in [json!(258), json!("258"), json!("XsXGR8")] {
            buffer["outputs"][0]["id"] = id;
            let c = card(json!([image, buffer]));
            assert!(c.artifact.is_none() && c.badge.contains("ambiguous"));
        }
        for outputs in [
            json!([{"id":257,"channel":1}]),
            json!([{"id":257,"channel":"0"}]),
            json!([{"id":257,"channel":0},{"id":258,"channel":1}]),
        ] {
            buffer["outputs"] = outputs;
            let c = card(json!([buffer, image]));
            assert!(c.artifact.is_none() && c.badge.contains("channel 0"));
        }
        for (name, id) in [("Buffer C", json!("opaque")), ("renamed", json!(259))] {
            buffer["name"] = json!(name);
            buffer["outputs"] = json!([{"id":id,"channel":0}]);
            image["inputs"] = json!([{"ctype":"buffer","channel":2,"id":id}]);
            let c = card(json!([buffer, image]));
            let (m, _) = bundle::decode(c.artifact.unwrap().bytes()).unwrap();
            assert_eq!(m.image.channels[0].source, "buffer:C");
        }
    }
    #[test]
    fn feedback_graph_uses_output_ids_not_renderpass_order() {
        let a = json!({"name":"Buffer A","type":"buffer","code":"feedback","outputs":[{"id":41}],"inputs":[{"ctype":"buffer","channel":3,"id":41,"sampler":{"filter":"nearest","wrap":"repeat","vflip":"false"}}]});
        let b = json!({"name":"Buffer B","type":"buffer","code":"second","outputs":[{"id":"second"}],"inputs":[{"ctype":"buffer","id":41,"channel":1}]});
        let mut image = pass("image", "draw");
        image["inputs"] = json!([{"ctype":"buffer","id":"second","channel":2,"sampler":{"filter":"mipmap","wrap":"clamp","vflip":false}}]);
        let c = card(json!([image, b, pass("common", "shared"), a]));
        let bytes = c.artifact.as_ref().unwrap().bytes();
        let (m, data) = bundle::decode(bytes).unwrap();
        assert!(data.is_empty());
        assert_eq!(m.common.as_deref(), Some("shared"));
        assert_eq!(m.buffers.len(), 2);
        let feedback = &m.buffers[0].channels[0];
        assert_eq!(
            (
                feedback.source.as_str(),
                feedback.slot,
                feedback.filter.as_str(),
                feedback.wrap.as_deref()
            ),
            ("buffer:A", 3, "nearest", Some("repeat"))
        );
        assert_eq!(m.buffers[1].channels[0].source, "buffer:A");
        assert_eq!(m.image.channels[0].source, "buffer:B");
        assert_eq!(m.image.channels[0].slot, 2);
        assert_eq!(m.image.channels[0].filter, "mipmap");
        assert!(m.image.source.contains("// License:"));
        let root = tempfile::tempdir().unwrap();
        let first = c.save(root.path()).unwrap();
        assert_eq!(first, root.path().join("Storm - aZ0b12.ptbundle"));
        assert_eq!(std::fs::read(&first).unwrap(), bytes);
        assert_ne!(first, c.save(root.path()).unwrap());
        image["inputs"][0]["sampler"]["vflip"] = json!("true");
        assert!(card(json!([image, a, b])).artifact.is_none());
    }
    #[test]
    fn silent_audio_noise_substitutes_and_external_media() {
        let mut p = pass("image", "draw");
        for kind in ["mic", "music", "musicstream"] {
            p["inputs"] = json!([{"ctype":kind,"channel":1,"src":"private"}]);
            let c = card(json!([p]));
            let bytes = c.artifact.as_ref().unwrap().bytes();
            assert!(c.badge.contains("silent until audio enabled"));
            let (m, _) = bundle::decode(bytes).unwrap();
            assert_eq!(m.image.channels[0].source, "audio");
            assert!(!String::from_utf8_lossy(bytes).contains("private"));
        }
        for (path, expected) in [
            (
                "/media/a/f735bee5b64ef98879dc618b016ecf7939a5756040c2cde21ccb15e69a6e1cfb.png",
                "noise-rgba-256",
            ),
            (
                "/media/a/0c7bf5fe9462d5bffbd11126e82908e39be3ce56220d900f633d58fb432e56f5.png",
                "noise-gray-256",
            ),
            (
                "/media/a/3083c722c0c738cad0f468383167a0d246f91af2bfa373e9c5c094fb8c8413e0.png",
                "noise-rgba-64",
            ),
        ] {
            p["inputs"] =
                json!([{"ctype":"texture","channel":0,"src":path,"sampler":{"vflip":"true"}}]);
            let c = card(json!([p]));
            assert!(c.badge.contains("Uses PaperToy noise substitute"));
            let (m, _) = bundle::decode(c.artifact.unwrap().bytes()).unwrap();
            assert_eq!(m.image.channels[0].source, expected);
            assert!(m.image.channels[0].vflip);
        }
        for kind in [
            "texture", "cubemap", "keyboard", "webcam", "volume", "video",
        ] {
            p["inputs"] = json!([{"ctype":kind,"channel":0,"src":"https://example.org/noise.png"}]);
            let c = card(json!([p]));
            assert!(
                c.badge.starts_with("Unsupported:")
                    && c.badge.contains(kind)
                    && c.artifact.is_none()
            );
        }
    }
    #[test]
    fn names_are_confined_and_never_clobber() {
        let dir = tempfile::tempdir().unwrap();
        let c = card(json!([pass("image", "source")]));
        let original = dir.path().join("Storm - aZ0b12.glsl");
        std::fs::write(&original, "existing").unwrap();
        for n in 2..=3 {
            let file = c.save(dir.path()).unwrap();
            assert_eq!(file, dir.path().join(format!("Storm - aZ0b12-{n}.glsl")));
            assert_eq!(std::fs::read_to_string(file).unwrap(), c.text().unwrap());
        }
        assert_eq!(std::fs::read_to_string(original).unwrap(), "existing");
    }
    #[test]
    fn explicit_and_ambiguous_ids_are_distinct() {
        assert_eq!(classify("abc123"), Ok(Query::TryId("abc123")));
        assert_eq!(classify("Xds3zN"), Ok(Query::TryId("Xds3zN")));
        assert_eq!(classify("Forest"), Ok(Query::TryId("Forest")));
        assert_eq!(classify("id:forest"), Ok(Query::Direct("forest")));
        assert_eq!(
            classify("https://www.shadertoy.com/view/abc123?foo"),
            Ok(Query::Direct("abc123"))
        );
        assert_eq!(classify("blue sky"), Ok(Query::Keyword));
        for q in [
            "id:bad",
            "https://example.com/view/abc123",
            "https://www.shadertoy.com/view/abcdef/extra",
            "https://www.shadertoy.com/view/../bad",
        ] {
            assert!(classify(q).is_err())
        }
    }
}
