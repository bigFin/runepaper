// SPDX-License-Identifier: GPL-3.0-only
use serde::Deserialize;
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
#[derive(Deserialize)]
struct Input {
    #[serde(default, rename = "ctype", alias = "type")]
    kind: String,
}
#[derive(Deserialize)]
struct Pass {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    name: String,
    inputs: Vec<Input>,
    code: String,
}
#[derive(Deserialize)]
struct Shader {
    info: Info,
    renderpass: Vec<Pass>,
    license: Option<String>,
}

pub struct Card {
    pub id: String,
    pub title: String,
    pub author: String,
    pub license: String,
    pub badge: String,
    pub source: Option<Arc<str>>,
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
        source: None,
    };
    if card.title.is_empty() || card.author.is_empty() {
        return Err("Missing shader attribution.");
    }
    let mut common = None;
    let mut image = None;
    for p in &renderpass {
        match p.kind.as_str() {
            "image" if image.is_none() => image = Some(&p.code),
            "common" if common.is_none() => common = Some(&p.code),
            other => {
                card.badge = match other {
                    "buffer"
                        if matches!(
                            p.name.as_str(),
                            "Buffer A" | "Buffer B" | "Buffer C" | "Buffer D"
                        ) =>
                    {
                        format!("Requires {}", p.name)
                    }
                    "buffer" => "Requires Buffer pass".into(),
                    "cubemap" => "Requires cubemap pass".into(),
                    "sound" => "Requires Sound pass".into(),
                    _ => "Unsupported pass layout".into(),
                };
                return Ok(card);
            }
        }
    }
    if let Some(input) = renderpass.iter().flat_map(|p| &p.inputs).next() {
        card.badge = match input.kind.as_str() {
            "music" | "musicstream" | "mic" => "Requires Shadertoy audio texture".into(),
            kind @ ("texture" | "cubemap" | "volume" | "keyboard" | "webcam" | "video") => {
                format!("Requires {kind}")
            }
            _ => "Requires unknown input".into(),
        };
        return Ok(card);
    }
    let Some(image) = image else { return Ok(card) };
    if image.trim().is_empty() || renderpass.iter().any(|p| p.code.contains('\0')) {
        card.badge = "Empty or invalid GLSL".into();
        return Ok(card);
    }
    let mut source = format!(
        "// Title: {}\n// Author: {}\n// Source: {VIEW}{}\n// License: {}\n",
        card.title, card.author, card.id, card.license
    );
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
    card.source = Some(Arc::from(source));
    Ok(card)
}

impl Card {
    pub fn save(&self, root: &Path) -> io::Result<PathBuf> {
        let source = self
            .source
            .as_deref()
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
            match crate::editor::create(root, &stem, source) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
                Ok(()) => return Ok(root.join(format!("{stem}.glsl"))),
            }
        }
        Err(io::Error::other("Too many copies in this folder"))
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
        let alone = card(json!([image])).source.unwrap();
        for blank in ["", " \r\n\t "] {
            let common = pass("common", blank);
            for passes in [json!([common, image]), json!([image, common])] {
                assert_eq!(card(passes).source.as_deref(), Some(alone.as_ref()));
            }
        }
        assert!(card(json!([image, pass("common", "\0")])).source.is_none());
        assert!(
            card(json!([pass("common", "valid"), pass("image", " \n")]))
                .source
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
        assert_eq!(a.source.as_deref().unwrap(), format!("{header}{image}"));
        let b = card(json!([
            pass("image", image),
            pass("common", "// license\nfloat x;")
        ]));
        assert_eq!(
            b.source.as_deref().unwrap(),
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
            ("buffer", "Buffer A", "Requires Buffer A"),
            ("cubemap", "Cube A", "Requires cubemap pass"),
            ("sound", "Image", "Requires Sound pass"),
            ("unknown", "Image", "Unsupported pass layout"),
        ] {
            let mut extra = pass(kind, "x");
            extra["name"] = json!(name);
            let c = card(json!([image, extra]));
            assert_eq!(c.badge, reason);
            assert!(c.source.is_none());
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
            assert!(c.source.is_none());
            if matches!(kind, "music" | "musicstream" | "mic") {
                assert_eq!(c.badge, "Requires Shadertoy audio texture")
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
            assert!(card(passes).source.is_none())
        }
        assert!(parse(json!({"info":{},"renderpass":[{}]}), "aZ0b12").is_err());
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
            assert_eq!(
                std::fs::read_to_string(file).unwrap(),
                c.source.as_deref().unwrap()
            );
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
