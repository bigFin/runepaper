// SPDX-License-Identifier: GPL-3.0-only
//! PaperToy PTBND001. Asset offsets are relative to the borrowed payload.
use serde::{
    Deserialize, Serialize,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use std::{fmt, io, path::Path};

const MAGIC: &[u8] = b"PTBND001";
const MANIFEST: usize = 2 << 20;
const PAYLOAD: usize = 64 << 20;
pub const MAX: usize = papertoy_profile_store::MAX_BUNDLE_BYTES as usize;
pub fn is_bundle(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}
pub fn path(p: &Path) -> bool {
    p.extension().is_some_and(|s| s == "ptbundle")
}

// serde's derived struct visitor also accepts positional arrays. Require
// objects, including nested passes, and stop growing lists at the wire cap.
struct Object<T>(T);
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Map<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Map<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, m: A) -> Result<Self::Value, A::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(m)).map(Object)
            }
        }
        d.deserialize_map(Map(std::marker::PhantomData))
    }
}
fn image<'de, D: de::Deserializer<'de>>(d: D) -> Result<Pass, D::Error> {
    Ok(Object::deserialize(d)?.0)
}
fn list<'de, D: de::Deserializer<'de>, T: Deserialize<'de>, const N: usize>(
    d: D,
) -> Result<Vec<T>, D::Error> {
    struct List<T, const N: usize>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for List<T, N> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            write!(f, "up to {N} objects")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut s: A) -> Result<Self::Value, A::Error> {
            let mut items = Vec::new();
            while let Some(Object(item)) = s.next_element()? {
                if items.len() == N {
                    return Err(de::Error::invalid_length(N + 1, &self));
                }
                items.push(item);
            }
            Ok(items)
        }
    }
    d.deserialize_seq(List::<T, N>(std::marker::PhantomData))
}
fn wrap<'de, D: de::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}
fn linear() -> String {
    "linear".into()
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Channel {
    pub slot: u8,
    pub source: String,
    #[serde(default = "linear")]
    pub filter: String,
    #[serde(
        default,
        deserialize_with = "wrap",
        skip_serializing_if = "Option::is_none"
    )]
    pub wrap: Option<String>,
    #[serde(default)]
    pub vflip: bool,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pass {
    pub source: String,
    #[serde(deserialize_with = "list::<_,_,4>")]
    pub channels: Vec<Channel>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Buffer {
    pub id: String,
    pub source: String,
    #[serde(deserialize_with = "list::<_,_,4>")]
    pub channels: Vec<Channel>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    id: String,
    width: u32,
    height: u32,
    format: String,
    offset: u64,
    length: u64,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u8,
    pub common: Option<String>,
    #[serde(deserialize_with = "image")]
    pub image: Pass,
    #[serde(default, deserialize_with = "list::<_,_,4>")]
    pub buffers: Vec<Buffer>,
    #[serde(default, deserialize_with = "list::<_,_,8>")]
    pub assets: Vec<Asset>,
}
pub struct Summary {
    pub audio: bool,
    pub buffers: usize,
    pub assets: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Binding {
    #[default]
    None,
    A,
    B,
    C,
    D,
    Audio,
}

impl Binding {
    pub const OPTIONS: [Self; 6] = [Self::None, Self::A, Self::B, Self::C, Self::D, Self::Audio];
    pub const LABELS: [&'static str; 6] = [
        "None", "Buffer A", "Buffer B", "Buffer C", "Buffer D", "Audio",
    ];
    fn source(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::A => Some("buffer:A"),
            Self::B => Some("buffer:B"),
            Self::C => Some("buffer:C"),
            Self::D => Some("buffer:D"),
            Self::Audio => Some("audio"),
        }
    }
}

/// Image, then A through D. Common has no bindings of its own.
pub fn studio(
    image: &str,
    common: &str,
    buffers: [&str; 4],
    bindings: [[Binding; 4]; 5],
) -> io::Result<Vec<u8>> {
    let channels = |index: usize| {
        bindings[index]
            .into_iter()
            .enumerate()
            .filter_map(|(slot, binding)| {
                Some(Channel {
                    slot: slot as u8,
                    source: binding.source()?.into(),
                    filter: "linear".into(),
                    wrap: None,
                    vflip: false,
                })
            })
            .collect()
    };
    let mut passes = Vec::new();
    for (i, source) in buffers.into_iter().enumerate() {
        if source.trim().is_empty() {
            if bindings[i + 1] != [Binding::None; 4] {
                return Err(invalid(&format!(
                    "Buffer {} has bindings but no GLSL",
                    (b'A' + i as u8) as char
                )));
            }
        } else {
            passes.push(Buffer {
                id: ((b'A' + i as u8) as char).to_string(),
                source: source.into(),
                channels: channels(i + 1),
            });
        }
    }
    if image.trim().is_empty() {
        return Err(invalid("Image GLSL is required"));
    }
    Manifest {
        version: 1,
        common: (!common.trim().is_empty()).then(|| common.into()),
        image: Pass {
            source: image.into(),
            channels: channels(0),
        },
        buffers: passes,
        assets: vec![],
    }
    .encode(&[])
}
fn invalid(msg: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Invalid PaperToy bundle: {msg}"),
    )
}
impl Manifest {
    pub fn check(&self, size: usize) -> io::Result<Summary> {
        if self.version != 1 || self.buffers.len() > 4 || self.assets.len() > 8 || size > PAYLOAD {
            return Err(invalid("unsupported version or graph size"));
        }
        let mut assets: Vec<_> = self.assets.iter().collect();
        assets.sort_by_key(|a| a.offset);
        let mut end = 0;
        for (i, a) in assets.iter().enumerate() {
            if !(1..=64).contains(&a.id.len())
                || !a
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                || assets[..i].iter().any(|other| other.id == a.id)
                || a.format != "rgba8"
                || !(1..=4096).contains(&a.width)
                || !(1..=4096).contains(&a.height)
                || a.length != u64::from(a.width * a.height * 4)
                || a.offset != end
            {
                return Err(invalid("invalid asset or pixel range"));
            }
            end += a.length;
        }
        if end != size as u64 {
            return Err(invalid("asset payload length mismatch"));
        }
        for (i, b) in self.buffers.iter().enumerate() {
            if !matches!(b.id.as_str(), "A" | "B" | "C" | "D")
                || self.buffers[..i].iter().any(|p| p.id == b.id)
            {
                return Err(invalid("invalid or duplicate buffer ID"));
            }
        }
        let common = self.common.as_deref().unwrap_or_default();
        let mut total = common.len();
        if common.contains('\0') {
            return Err(invalid("[Common] NUL in source"));
        }
        let mut audio = false;
        for (src, channels) in std::iter::once((&self.image.source, &self.image.channels))
            .chain(self.buffers.iter().map(|b| (&b.source, &b.channels)))
        {
            total += src.len();
            if src.is_empty() || src.contains('\0') || total > crate::validator::MAX_SOURCE {
                return Err(invalid(
                    "empty, NUL-containing or over 1 MiB aggregate GLSL",
                ));
            }
            let mut used = [false; 4];
            for c in channels {
                if c.slot > 3
                    || std::mem::replace(&mut used[c.slot as usize], true)
                    || !matches!(c.filter.as_str(), "nearest" | "linear" | "mipmap")
                    || !matches!(c.wrap.as_deref(), None | Some("repeat" | "clamp"))
                {
                    return Err(invalid("invalid sampler or duplicate channel slot"));
                }
                match c.source.as_str() {
                    "audio" => audio = true,
                    "noise-rgba-256" | "noise-gray-256" | "noise-rgba-64" => (),
                    s if !c.vflip
                        && self
                            .buffers
                            .iter()
                            .any(|b| s.strip_prefix("buffer:") == Some(b.id.as_str())) =>
                    {
                        ()
                    }
                    s if assets
                        .iter()
                        .any(|a| s.strip_prefix("asset:") == Some(a.id.as_str())) =>
                    {
                        ()
                    }
                    _ => return Err(invalid("unresolved channel or flipped buffer")),
                }
            }
        }
        Ok(Summary {
            audio,
            buffers: self.buffers.len(),
            assets: assets.len(),
        })
    }
    pub fn encode(&self, payload: &[u8]) -> io::Result<Vec<u8>> {
        self.check(payload.len())?;
        let json = serde_json::to_vec(self)?;
        if json.len() > MANIFEST {
            return Err(invalid("manifest exceeds 2 MiB"));
        }
        Ok([MAGIC, &(json.len() as u32).to_be_bytes(), &json, payload].concat())
    }
}
pub fn decode(bytes: &[u8]) -> io::Result<(Manifest, &[u8])> {
    if !is_bundle(bytes) || !(12..=MAX).contains(&bytes.len()) {
        return Err(invalid("header or file size"));
    }
    let n = u32::from_be_bytes(bytes[8..12].try_into().unwrap()) as usize;
    if !(1..=MANIFEST).contains(&n) || n + 12 > bytes.len() || bytes.len() - 12 - n > PAYLOAD {
        return Err(invalid("manifest or payload size"));
    }
    let Object(m) = serde_json::from_slice::<Object<Manifest>>(&bytes[12..12 + n])
        .map_err(|e| invalid(&e.to_string()))?;
    let data = &bytes[12 + n..];
    m.check(data.len())?;
    Ok((m, data))
}

#[cfg(test)]
pub fn fixture() -> Vec<u8> {
    let m:Manifest=serde_json::from_value(serde_json::json!({
        "version":1,"common":"vec4 paint(vec4 n){return vec4(n.rgb,1.);}",
        "buffers":[{"id":"A","source":"void mainImage(out vec4 c,in vec2 p){c=paint(texture(iChannel0,p/64.));}","channels":[{"slot":0,"source":"noise-rgba-64"}]}],
        "image":{"source":"void mainImage(out vec4 c,in vec2 p){c=texture(iChannel1,p/iResolution.xy);}","channels":[{"slot":1,"source":"buffer:A"}]}
    })).unwrap();
    m.encode(&[]).unwrap()
}
#[cfg(test)]
mod tests {
    use super::*;
    fn raw(json: &str) -> Vec<u8> {
        [MAGIC, &(json.len() as u32).to_be_bytes(), json.as_bytes()].concat()
    }
    #[test]
    fn round_trip_and_exact_asset_ranges() {
        let bytes = fixture();
        let (mut m, data) = decode(&bytes).unwrap();
        assert_eq!(m.encode(data).unwrap(), bytes);
        for (id, offset) in [("tile", 4), ("pixel", 0)] {
            m.assets.push(Asset {
                id: id.into(),
                width: 1,
                height: 1,
                format: "rgba8".into(),
                offset,
                length: 4,
            });
        }
        m.image.channels.push(Channel {
            slot: 3,
            source: "asset:tile".into(),
            filter: linear(),
            wrap: None,
            vflip: true,
        });
        let bytes = m.encode(b"\0abcdefg").unwrap();
        assert_eq!(decode(&bytes).unwrap().1, b"\0abcdefg");
        for offset in [0, 3, 5, u64::MAX] {
            m.assets[0].offset = offset;
            assert!(m.encode(&[0; 8]).is_err())
        }
        m.assets[0].offset = 4;
        m.assets[0].width = 4097;
        assert!(m.encode(&[0; 8]).is_err());
    }
    #[test]
    fn strict_json_graph_headers_and_limits() {
        for doc in [
            r#"{"version":1,"image":{"source":"x","channels":[]},"bad":0}"#,
            r#"{"version":1,"version":1,"image":{"source":"x","channels":[]}}"#,
            r#"{"version":1,"image":["x",[]]}"#,
            r#"{"version":1,"image":{"source":"x","channels":[{"slot":0,"source":"audio","wrap":null}]}}"#,
            r#"{"version":1,"image":{"source":"x","channels":[{"slot":"0","source":"audio"}]}}"#,
            r#"{"version":1,"image":{"source":"x","channels":[{"slot":0,"source":"audio"},{"slot":0,"source":"audio"}]}}"#,
            r#"{"version":1,"image":{"source":"x","channels":[{"slot":0,"source":"buffer:A"}]}}"#,
            r#"{"version":1,"image":{"source":"\u0000","channels":[]}}"#,
        ] {
            assert!(decode(&raw(doc)).is_err(), "{doc}")
        }
        let mut bytes = fixture();
        for n in 0..bytes.len() {
            assert!(decode(&bytes[..n]).is_err())
        }
        let (mut m, _) = decode(&bytes).unwrap();
        m.image.channels[0].vflip = true;
        assert!(m.encode(&[]).is_err());
        m.image.channels[0].vflip = false;
        m.common = Some("x".repeat(1 << 20));
        assert!(m.encode(&[]).is_err());
        bytes.push(0);
        assert!(decode(&bytes).is_err());
        bytes[8..12].copy_from_slice(&((MANIFEST + 1) as u32).to_be_bytes());
        assert!(decode(&bytes).is_err());
        bytes.resize(MAX + 1, 0);
        assert!(decode(&bytes).is_err());
    }
    #[test]
    #[ignore = "set PAPERTOY_TEST_STILL_HELPER to the packaged libexec/validate-glsl"]
    fn packaged_graph() {
        use crate::validator::{StillPreview, preview, validate_import};
        let helper =
            std::path::PathBuf::from(std::env::var_os("PAPERTOY_TEST_STILL_HELPER").unwrap());
        let token = std::sync::atomic::AtomicBool::new(false);
        for id in ["InkCurrents", "MossTuring", "PhosphorTrails", "RippleBasin"] {
            let graph = crate::community::favorite_bundle(id).unwrap();
            validate_import(&helper, graph, &token).unwrap_or_else(|e| panic!("{id}: {e}"));
        }
        let bytes = fixture();
        validate_import(&helper, &bytes, &token).unwrap();
        let frame = preview(
            &helper,
            &StillPreview::new(crate::live_preview::Document::New, Some(&bytes)),
        )
        .unwrap();
        assert_eq!(frame.len(), 384 * 216 * 4);
        assert!(frame.chunks_exact(4).any(|p| p != &frame[..4]));
        let dir = tempfile::tempdir().unwrap();
        crate::lock_still::export_png(
            &helper,
            &bytes,
            crate::lock_still::Size {
                width: 640,
                height: 360,
            },
            &dir.path().join("lock.png"),
            &token,
        )
        .unwrap();
        for label in ["[Common]", "[Image]", "[Buffer A]"] {
            let (mut m, _) = decode(&bytes).unwrap();
            let source = match label {
                "[Common]" => m.common.as_mut().unwrap(),
                "[Image]" => &mut m.image.source,
                _ => &mut m.buffers[0].source,
            };
            *source = "bad syntax".into();
            let error = validate_import(&helper, &m.encode(&[]).unwrap(), &token).unwrap_err();
            assert!(
                error.contains(label) && error.starts_with("Invalid GLSL"),
                "{error}"
            );
        }
    }
}
#[test]
fn studio_encodes_common_forward_references_feedback_and_audio() {
    use Binding::{A, Audio, D, None};
    let matrix = [
        [A, None, D, Audio],
        [A, D, None, None],
        [None; 4],
        [None; 4],
        [A, None, None, None],
    ];
    let bytes = studio("image", "common", ["buffer a", "", "", "buffer d"], matrix).unwrap();
    let (graph, payload) = decode(&bytes).unwrap();
    assert!(payload.is_empty());
    assert_eq!(graph.common.as_deref(), Some("common"));
    assert_eq!(
        graph
            .buffers
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["A", "D"]
    );
    assert_eq!(
        graph
            .image
            .channels
            .iter()
            .map(|ch| (ch.slot, ch.source.as_str()))
            .collect::<Vec<_>>(),
        [(0, "buffer:A"), (2, "buffer:D"), (3, "audio")]
    );
    assert!(graph.check(0).unwrap().audio);
    assert!(studio("image", "", ["buffer a", "", "", ""], matrix).is_err());
    assert!(studio(" ", "", [""; 4], [[None; 4]; 5]).is_err());
    assert!(studio("image", "\0", [""; 4], [[None; 4]; 5]).is_err());
    assert!(studio(&"x".repeat(1 << 20), "common", [""; 4], [[None; 4]; 5]).is_err());
}
