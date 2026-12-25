// SPDX-License-Identifier: GPL-3.0-only
//! Offline originals. Only an explicit save publishes a file in Local.
use crate::{
    Settings,
    catalog::Command,
    editor, favorites,
    live_preview::Document,
    settings::{Page, Workspace, favorite_button, favorites_filter, shuffle_button},
    validator::Request,
};
use rune::{El, LiveRegion, ScrollSpec, TextEdit, Tx, col, row, text, tok::space};
use rune_kit::{Button, ButtonVariant, Kit, TextInput};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

struct Shader {
    id: &'static str,
    title: &'static str,
    author: &'static str,
    license: &'static str,
    description: &'static str,
    tags: &'static [&'static str],
    source: &'static str,
}

static CATALOG: &[Shader] = &[
    Shader {
        id: "DriftField",
        title: "Drift Field",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Drift through layers of stars and wisps of nebula.",
        tags: &["space", "parallax", "starfield"],
        source: include_str!("../community/DriftField.glsl"),
    },
    Shader {
        id: "JadeRibbons",
        title: "Jade Ribbons",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Twisting silk ribbons catch the light along their edges.",
        tags: &["abstract", "teal", "flow"],
        source: include_str!("../community/JadeRibbons.glsl"),
    },
    Shader {
        id: "RuneDodeca",
        title: "Rune Dodeca",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "A rotating dodecahedron in mint and jade.",
        tags: &["geometry", "3D", "kinetic"],
        source: include_str!("../community/RuneDodeca.glsl"),
    },
    Shader {
        id: "SolarisRings",
        title: "Solaris Rings",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Luminous rings turn on tilted axes.",
        tags: &["geometry", "orbit", "kinetic"],
        source: include_str!("../community/SolarisRings.glsl"),
    },
    Shader {
        id: "TideCaustics",
        title: "Tide Caustics",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Rippling waves bend light into shifting patterns.",
        tags: &["water", "ocean", "flow"],
        source: include_str!("../community/TideCaustics.glsl"),
    },
    Shader {
        id: "EverforestMist",
        title: "Everforest Mist",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Golden fireflies drift through fog and rows of dark pines.",
        tags: &["forest", "mist", "audio reactive"],
        source: include_str!("../community/EverforestMist.glsl"),
    },
    Shader {
        id: "LiquidObsidian",
        title: "Liquid Obsidian",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Kick drums send iridescent ripples through a glossy dark alloy.",
        tags: &["metal", "ferrofluid", "audio reactive"],
        source: include_str!("../community/LiquidObsidian.glsl"),
    },
    Shader {
        id: "SynthGridHorizon",
        title: "Synth Grid Horizon",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "A neon grid runs toward a striped sunset behind jagged mountain ridges.",
        tags: &["synthwave", "sunset", "audio reactive"],
        source: include_str!("../community/SynthGridHorizon.glsl"),
    },
    Shader {
        id: "BioluminescentReef",
        title: "Bioluminescent Reef",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Translucent jellyfish weave glowing filaments through drifting plankton.",
        tags: &["ocean", "jellyfish", "audio reactive"],
        source: include_str!("../community/BioluminescentReef.glsl"),
    },
    Shader {
        id: "SacredGeometry",
        title: "Sacred Geometry",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Engraved golden rings and petals turn like a celestial clock.",
        tags: &["geometry", "mandala", "audio reactive"],
        source: include_str!("../community/SacredGeometry.glsl"),
    },
    Shader {
        id: "PrismCaustics",
        title: "Prism Caustics",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Refracted light draws shifting spectral seams across the seabed.",
        tags: &["water", "refraction", "audio reactive"],
        source: include_str!("../community/PrismCaustics.glsl"),
    },
    Shader {
        id: "VelvetAurora",
        title: "Velvet Aurora",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Folded aurora curtains glow over a quiet, cold starfield.",
        tags: &["aurora", "starfield", "audio reactive"],
        source: include_str!("../community/VelvetAurora.glsl"),
    },
    Shader {
        id: "AnalogWaves",
        title: "Analog Waves",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Turquoise and amber phosphor traces dance across an oscilloscope face.",
        tags: &["oscilloscope", "ribbons", "audio reactive"],
        source: include_str!("../community/AnalogWaves.glsl"),
    },
    Shader {
        id: "CosmicNebula",
        title: "Cosmic Nebula",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Starlight flickers through a cobalt nebula with a breathing amber core.",
        tags: &["space", "starfield", "audio reactive"],
        source: include_str!("../community/CosmicNebula.glsl"),
    },
    Shader {
        id: "EmeraldCathedral",
        title: "Emerald Cathedral",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Tall jade vaults frame shafts of light that pulse through drifting mist.",
        tags: &["architecture", "everforest", "audio reactive"],
        source: include_str!("../community/EmeraldCathedral.glsl"),
    },
    Shader {
        id: "CyberRain",
        title: "Cyber Rain",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Night rain cuts through neon haze as the beat sends ripples down the street.",
        tags: &["rain", "neon", "audio reactive"],
        source: include_str!("../community/CyberRain.glsl"),
    },
    Shader {
        id: "InkCurrents",
        title: "Ink Currents",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Jade and ochre dye wind through a changing curl field.",
        tags: &["organic", "ink", "fluid", "audio reactive"],
        source: include_str!("../community/InkCurrents.glsl"),
    },
    Shader {
        id: "MossTuring",
        title: "Moss Turing",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Reaction and diffusion grow colonies of Everforest moss.",
        tags: &["Everforest", "organic", "morphogenesis", "audio reactive"],
        source: include_str!("../community/MossTuring.glsl"),
    },
    Shader {
        id: "PhosphorTrails",
        title: "Phosphor Trails",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Firefly orbits leave traces of phosphor on a dark sky.",
        tags: &["atmospheric", "orbit", "light", "audio reactive"],
        source: include_str!("../community/PhosphorTrails.glsl"),
    },
    Shader {
        id: "RippleBasin",
        title: "Ripple Basin",
        author: "RunePaper",
        license: "GPL-3.0-only",
        description: "Two moving emitters send interfering waves across a forest pool.",
        tags: &["water", "organic", "waves", "audio reactive"],
        source: include_str!("../community/RippleBasin.glsl"),
    },
];

fn feedback_buffer(id: &str) -> Option<(&'static str, &'static std::sync::OnceLock<Vec<u8>>)> {
    static INK: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    static MOSS: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    static TRAILS: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    static RIPPLE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    Some(match id {
        "InkCurrents" => (include_str!("../community/ink-current-a.glsl"), &INK),
        "MossTuring" => (include_str!("../community/moss-turing-a.glsl"), &MOSS),
        "PhosphorTrails" => (include_str!("../community/phosphor-trails-a.glsl"), &TRAILS),
        "RippleBasin" => (include_str!("../community/ripple-basin-a.glsl"), &RIPPLE),
        _ => return None,
    })
}

impl Shader {
    fn bytes(&self) -> &[u8] {
        if let Some((pass, cache)) = feedback_buffer(self.id) {
            use crate::bundle::Binding::{A, B, None};
            cache.get_or_init(|| {
                crate::bundle::studio(
                    self.source,
                    include_str!("../community/feedback-common.glsl"),
                    [
                        pass,
                        include_str!("../community/feedback-halo-b.glsl"),
                        "",
                        "",
                    ],
                    [
                        [A, B, None, None],
                        [A, None, None, None],
                        [A, None, None, None],
                        [None; 4],
                        [None; 4],
                    ],
                )
                .expect("bundled feedback graph")
            })
        } else {
            self.source.as_bytes()
        }
    }
}

pub(super) fn extension(id: &str) -> &'static str {
    if feedback_buffer(id).is_some() {
        "ptbundle"
    } else {
        "glsl"
    }
}

pub(super) fn favorite_bundle(id: &str) -> Option<&'static [u8]> {
    feedback_buffer(id)?;
    CATALOG
        .iter()
        .find(|shader| shader.id == id)
        .map(Shader::bytes)
}

pub(super) fn favorite_source(id: &str) -> Option<&'static str> {
    CATALOG
        .iter()
        .find(|shader| shader.id == id)
        .map(|shader| shader.source)
}

pub(super) fn export_choices() -> impl Iterator<Item = (&'static str, &'static str)> {
    CATALOG.iter().map(|shader| (shader.id, shader.title))
}

fn search(query: &str) -> impl Iterator<Item = &'static Shader> {
    let query = crate::settings::Search::new(query);
    CATALOG.iter().filter(move |shader| {
        query.matches(
            [
                shader.title,
                shader.id,
                shader.author,
                shader.description,
                if extension(shader.id) == "ptbundle" {
                    "multi-buffer feedback bundle"
                } else {
                    "single-pass GLSL"
                },
            ]
            .into_iter()
            .chain(shader.tags.iter().copied()),
        )
    })
}

struct PendingApply {
    token: Arc<AtomicBool>,
    generation: u64,
    quiet_intent: Option<(crate::controller::Quiet, u64)>,
}

#[derive(Default)]
pub struct Browser {
    query: TextEdit,
    favorites_only: bool,
    selected: Option<&'static Shader>,
    pending: Option<PendingApply>,
    notice: String,
}

impl Browser {
    pub fn cancel_apply(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.token.store(true, Ordering::Release);
            self.notice = "Apply canceled. Choose Save & Apply again to continue.".into();
        }
    }

    pub fn leave(&mut self) {
        self.cancel_apply();
        self.selected = None;
        self.notice.clear();
    }

    pub fn preview(&self) -> Option<(Document, Option<&[u8]>)> {
        let shader = self.selected?;
        Some((Document::Community(shader.id), Some(shader.bytes())))
    }
}

fn select(s: &mut Settings, shader: &'static Shader) {
    s.community.leave();
    s.community.selected = Some(shader);
    s.request_preview();
}

fn visible(s: &Settings) -> impl Iterator<Item = &'static Shader> + '_ {
    search(&s.community.query.text).filter(|shader| {
        !s.community.favorites_only || s.favorites.contains(&favorites::community(shader.id))
    })
}

fn update_filter(s: &mut Settings, tx: &mut Tx) {
    if s.community
        .selected
        .is_some_and(|current| !visible(s).any(|shader| shader.id == current.id))
    {
        s.community.leave();
        s.sync_live_preview();
    }
    tx.scroll_to_y("community-list", 0.);
}

pub(super) fn clear_search(s: &mut Settings, tx: &mut Tx) -> bool {
    if s.community.query.text.is_empty() {
        return false;
    }
    s.community.query = TextEdit::default();
    update_filter(s, tx);
    tx.focus("community-search", true);
    true
}

pub(super) fn shuffle_enabled(s: &Settings) -> bool {
    let current = s.community.selected.map(|shader| shader.id);
    visible(s).any(|shader| Some(shader.id) != current)
}

pub(super) fn shuffle(s: &mut Settings, tx: &mut Tx) {
    let current = s.community.selected.map(|shader| shader.id);
    if let Some(shader) = favorites::shuffle(visible(s), |shader| Some(shader.id) == current) {
        select(s, shader);
        tx.scroll_into_view_in("community-list", format!("community-{}", shader.id));
    }
}

pub(super) fn apply_enabled(s: &Settings) -> bool {
    s.community.selected.is_some()
        && s.community.pending.is_none()
        && s.import_apply_blocked().is_none()
}

pub(super) fn apply(s: &mut Settings) {
    let Some(shader) = s.community.selected else {
        return;
    };
    if s.community.pending.is_some() {
        return;
    }
    if let Some(reason) = s.import_apply_blocked() {
        s.community.notice = reason.into();
        return;
    }
    let token = Arc::new(AtomicBool::new(false));
    let request = Request::Import(Arc::from(shader.bytes()), token.clone());
    if s.validator
        .as_ref()
        .is_some_and(|tx| tx.try_send(request).is_ok())
    {
        s.community.pending = Some(PendingApply {
            token,
            generation: s.generation,
            quiet_intent: s.apply_intent(),
        });
        s.community.notice = "Validating before applying…".into();
    } else {
        s.community.notice = "Validator unavailable or busy. Try again shortly.".into();
    }
}

pub fn validated(s: &mut Settings, token: Arc<AtomicBool>, result: Result<(), String>) {
    let Some(pending) = &s.community.pending else {
        return;
    };
    if !Arc::ptr_eq(&pending.token, &token) {
        return;
    }
    if s.page != Page::Wallpaper
        || s.workspace != Workspace::Community
        || pending.generation != s.generation
        || pending.quiet_intent != s.apply_intent()
    {
        s.community.cancel_apply();
        return;
    }
    s.community.pending = None;
    if let Err(message) = result {
        s.community.notice = message;
    } else if let Some(reason) = s.import_apply_blocked() {
        s.community.notice = reason.into();
    } else {
        save(s, true);
    }
}

fn save(s: &mut Settings, apply: bool) {
    if s.page != Page::Wallpaper || s.workspace != Workspace::Community {
        return;
    }
    let Some(shader) = s.community.selected else {
        return;
    };
    let ext = extension(shader.id);
    let filename = format!("{}.{ext}", shader.id);
    let save = if ext == "ptbundle" {
        editor::create_bundle(&s.library, shader.id, shader.bytes())
    } else {
        editor::create(&s.library, shader.id, shader.source)
    };
    match save {
        Ok(()) => {
            if apply {
                s.apply_import(s.library.join(&filename), blake3::hash(shader.bytes()));
            } else {
                s.community.notice = format!("Saved {filename} to Local. Wallpaper unchanged.");
            }
            s.catalog_command(Command::Open);
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            s.community.notice =
                format!("{filename} already exists in Local. Nothing was overwritten.");
        }
        Err(e) => s.community.notice = format!("Cannot save {filename}: {e}"),
    }
}

pub fn view(s: &Settings, k: &Kit, wide: bool) -> El {
    let b = &s.community;
    let note = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_muted);
    let toolbar = row()
        .items_center()
        .gap(space::S1)
        .child(
            TextInput::new(&b.query)
                .label("Search Community")
                .placeholder("Search Community…")
                .on_edit(|s: &mut Settings| &mut s.community.query)
                .on_change(update_filter)
                .build(k)
                .key("community-search")
                .grow(1.)
                .min_w(0.),
        )
        .child(
            favorites_filter(b.favorites_only)
                .on_press_tx(|s: &mut Settings, tx| {
                    s.community.favorites_only = !s.community.favorites_only;
                    update_filter(s, tx);
                })
                .build(k)
                .key("community-favorites")
                .press_on_return(),
        )
        .child(
            shuffle_button(!shuffle_enabled(s))
                .on_press_tx(shuffle)
                .build(k)
                .key("community-shuffle")
                .press_on_return(),
        );
    let mut list = col().min_w(0.).gap(space::S1);
    let mut shaders = visible(s).peekable();
    if shaders.peek().is_none() {
        let empty = if b.favorites_only {
            "No matching favorites."
        } else {
            "No matching shaders."
        };
        list = list.child(note(empty).live_region(LiveRegion::Polite));
    }
    for shader in shaders {
        list = list.child(
            Button::new(shader.title)
                .pressed(b.selected.is_some_and(|item| item.id == shader.id))
                .on_press(move |s: &mut Settings| select(s, shader))
                .build(k)
                .key(format!("community-{}", shader.id))
                .w_full()
                .justify_start()
                .press_on_return(),
        );
    }
    let list = col()
        .key("community-list")
        .max_h(if wide { 380. } else { 220. })
        .scroll(ScrollSpec::default())
        .child(list.w_full());
    let mut detail = col().min_w(0.).gap(space::S2);
    if let Some(shader) = b.selected {
        detail = detail
            .child(
                row()
                    .items_center()
                    .gap(space::S2)
                    .child(
                        text(shader.title)
                            .role("heading")
                            .font(k.ty.body_medium)
                            .color(k.c.text_base),
                    )
                    .child(favorite_button(
                        s,
                        k,
                        favorites::community(shader.id),
                        "community-star",
                        update_filter,
                    )),
            )
            .child(note(&format!("{} · {}", shader.author, shader.license)))
            .child(note(shader.description))
            .child(note(&shader.tags.join(" · ")))
            .children(
                (extension(shader.id) == "ptbundle")
                    .then(|| note("Multi-buffer feedback · Buffers A and B + Image")),
            );
        if let Some(frame) = &s.preview_image {
            detail = detail.child(
                rune::el()
                    .w_full()
                    .max_w(384.)
                    .aspect_ratio(16. / 9.)
                    .pixels_fit(frame, rune::SurfaceFit::Fit),
            );
        }
        detail = detail.children(crate::settings::preview_meter(s, k));
        if !s.preview_notice.is_empty() {
            detail = detail.child(note(&s.preview_notice));
        }
        let blocked = s.import_apply_blocked();
        let intent = s.apply_intent();
        detail = detail
            .child(
                row()
                    .flex_wrap()
                    .gap(space::S2)
                    .child(
                        Button::new("Save to Library")
                            .disabled(b.pending.is_some())
                            .on_press(|s: &mut Settings| save(s, false))
                            .build(k)
                            .key("Save to Library")
                            .press_on_return(),
                    )
                    .child(
                        Button::new(s.save_apply_label())
                            .variant(ButtonVariant::Contrast)
                            .disabled(!apply_enabled(s))
                            .on_press(move |s: &mut Settings| {
                                if s.apply_intent() == intent {
                                    apply(s);
                                }
                            })
                            .build(k)
                            .key("Save & Apply")
                            .press_on_return(),
                    ),
            )
            .children(blocked.map(note));
        if !b.notice.is_empty() {
            detail = detail.child(note(&b.notice).live_region(LiveRegion::Polite));
        }
    } else {
        detail = detail.child(note(
            "Select a shader for a silent preview. Save it to add it to Local.",
        ));
    }
    col()
        .w_full()
        .gap(space::S2)
        .child(note("Offline collection · No API key required."))
        .child(toolbar.w_full().max_w(440.))
        .children(
            (!s.favorites_notice.is_empty())
                .then(|| note(&s.favorites_notice).live_region(LiveRegion::Polite)),
        )
        .child(if wide {
            row()
                .items_start()
                .gap(space::S3)
                .child(list.w(280.))
                .child(detail.w(0.).grow(1.))
        } else {
            col()
                .gap(space::S2)
                .child(list.w_full())
                .child(detail.w_full())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        controller::{Action, Job, Playback, Quiet, Report, ShaderSource},
        settings::StatusKind,
    };
    use std::{fs, sync::mpsc::sync_channel};

    #[test]
    fn offline_catalog_search_includes_metadata_and_preserves_headers() {
        let ids = |query| search(query).map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(
            ids(""),
            [
                "DriftField",
                "JadeRibbons",
                "RuneDodeca",
                "SolarisRings",
                "TideCaustics",
                "EverforestMist",
                "LiquidObsidian",
                "SynthGridHorizon",
                "BioluminescentReef",
                "SacredGeometry",
                "PrismCaustics",
                "VelvetAurora",
                "AnalogWaves",
                "CosmicNebula",
                "EmeraldCathedral",
                "CyberRain",
                "InkCurrents",
                "MossTuring",
                "PhosphorTrails",
                "RippleBasin",
            ]
        );
        assert_eq!(ids("  RUNEPAPER "), ids(""));
        assert_eq!(ids("audio reactive"), ids("")[5..]);
        assert_eq!(ids("jAdE RiB"), ["JadeRibbons"]);
        assert_eq!(ids("pArAlLaX"), ["DriftField"]);
        assert_eq!(ids("tilted axes"), ["SolarisRings"]);
        assert!(ids("unknown").is_empty());
        for shader in CATALOG {
            assert_eq!(shader.license, "GPL-3.0-only");
            assert!(
                shader
                    .source
                    .lines()
                    .next()
                    .unwrap()
                    .contains("SPDX-License-Identifier: GPL-3.0-only")
            );
        }
    }

    #[test]
    fn switching_and_preview_are_read_only_and_saving_never_clobbers() {
        let tmp = tempfile::tempdir().unwrap();
        let (worker, jobs) = sync_channel(1);
        let (validator, requests) = sync_channel(1);
        let s = Settings {
            profile_dir: tmp.path().join("profile"),
            library: tmp.path().join("local"),
            generation: 1,
            playback: Playback::Running,
            worker: Some(worker),
            window_open: true,
            preview_enabled: true,
            validator: Some(validator),
            draft: Some("local.glsl".into()),
            ..Default::default()
        };
        let mut rt = rune::Runtime::new(
            s,
            crate::settings::view,
            (900., 650.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        let click = |rt: &mut rune::Runtime<Settings>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
        };
        assert_eq!(rt.state.workspace, Workspace::Local);
        click(&mut rt, "segment1");
        assert_eq!(rt.state.workspace, Workspace::Community);
        click(&mut rt, "community-DriftField");
        let Request::Preview(request) = requests.try_recv().unwrap() else {
            panic!()
        };
        assert!(request.matches(
            &Document::Community("DriftField"),
            Some(CATALOG[0].source.as_bytes())
        ));
        assert!(!rt.state.library.exists() && !rt.state.profile_dir.exists());
        click(&mut rt, "Save to Library");
        let path = rt.state.library.join("DriftField.glsl");
        assert_eq!(fs::read_to_string(&path).unwrap(), CATALOG[0].source);
        fs::write(&path, "mine").unwrap();
        click(&mut rt, "Save to Library");
        assert!(rt.state.community.notice.contains("already exists"));
        assert_eq!(fs::read_to_string(path).unwrap(), "mine");
        click(&mut rt, "segment2");
        assert!(request.cancelled());
        assert_eq!(rt.state.workspace, Workspace::Shadertoy);
        click(&mut rt, "segment0");
        assert_eq!(rt.state.workspace, Workspace::Local);
        assert_eq!(rt.state.draft, Some("local.glsl".into()));
        assert!(rt.state.playback == Playback::Running && jobs.try_recv().is_err());
    }

    #[test]
    fn favorites_search_and_shuffle_use_visible_entries_without_applying() {
        let tmp = tempfile::tempdir().unwrap();
        let (worker, jobs) = sync_channel(1);
        let (live, _) = crate::live_preview::Control::channel();
        let mut s = Settings {
            profile_dir: tmp.path().join("profile"),
            library: tmp.path().join("local"),
            worker: Some(worker),
            window_open: true,
            live_preview: Some(live),
            ..Default::default()
        };
        s.switch_workspace(Workspace::Community);
        let mut rt = rune::Runtime::new(
            s,
            crate::settings::view,
            (900., 650.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        let click = |rt: &mut rune::Runtime<Settings>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
        };
        for id in ["community-DriftField", "community-JadeRibbons"] {
            click(&mut rt, id);
            click(&mut rt, "community-star");
        }
        click(&mut rt, "community-favorites");
        let ids = |s: &Settings| visible(s).map(|shader| shader.id).collect::<Vec<_>>();
        assert_eq!(ids(&rt.state), ["DriftField", "JadeRibbons"]);
        click(&mut rt, "community-shuffle");
        assert_eq!(
            rt.state.live_generation.as_ref().unwrap().document,
            Document::Community("DriftField")
        );
        click(&mut rt, "community-shuffle");
        assert_eq!(
            rt.state.live_generation.as_ref().unwrap().document,
            Document::Community("JadeRibbons")
        );
        click(&mut rt, "community-star");
        assert_eq!(ids(&rt.state), ["DriftField"]);
        assert!(rt.state.community.selected.is_none());
        click(&mut rt, "community-search");
        rt.paste("teal");
        rt.frame(0.);
        assert!(ids(&rt.state).is_empty());
        click(&mut rt, "community-favorites");
        assert_eq!(ids(&rt.state), ["JadeRibbons"]);
        assert!(!rt.state.library.exists() && jobs.try_recv().is_err());
    }

    #[test]
    fn hidden_pages_cancel_community_apply_and_reject_late_validation() {
        for page in [Page::AppSettings, Page::Experimental] {
            for cancel_on_navigation in [true, false] {
                let tmp = tempfile::tempdir().unwrap();
                let (worker, jobs) = sync_channel(1);
                let (validator, requests) = sync_channel(1);
                let mut s = Settings {
                    library: tmp.path().join("local"),
                    generation: 1,
                    output: Some(papertoy_profile_store::DisplayTarget::All),
                    worker: Some(worker),
                    validator: Some(validator),
                    ..Default::default()
                };
                s.switch_workspace(Workspace::Community);
                select(&mut s, &CATALOG[0]);
                apply(&mut s);
                let Request::Import(_, token) = requests.try_recv().unwrap() else {
                    panic!("expected Community validation")
                };
                if cancel_on_navigation {
                    s.switch_page(page);
                    assert!(token.load(Ordering::Acquire));
                    assert!(s.community.pending.is_none());
                } else {
                    // Independently exercise the callback's commit guard.
                    s.page = page;
                }
                validated(&mut s, token, Ok(()));
                assert!(!s.library.exists());
                assert!(jobs.try_recv().is_err());
                assert!(s.community.pending.is_none());
                assert_eq!(s.workspace, Workspace::Community);
                s.switch_page(Page::Wallpaper);
                apply(&mut s);
                assert!(matches!(requests.try_recv(), Ok(Request::Import(..))));
            }
        }
    }

    #[test]
    fn external_quiet_cycle_cancels_delayed_community_apply() {
        let tmp = tempfile::tempdir().unwrap();
        let (worker, jobs) = sync_channel(1);
        let (validator, requests) = sync_channel(1);
        let mut s = Settings {
            library: tmp.path().join("local"),
            generation: 3,
            output: Some(papertoy_profile_store::DisplayTarget::All),
            worker: Some(worker),
            validator: Some(validator),
            ..Default::default()
        };
        s.switch_workspace(Workspace::Community);
        select(&mut s, &CATALOG[0]);
        apply(&mut s);
        let Request::Import(_, token) = requests.try_recv().unwrap() else {
            panic!("expected Community validation")
        };
        for (quiet_epoch, quiet) in [(1, Quiet::On), (2, Quiet::Off)] {
            s.report(Report {
                id: 2,
                quiet_event: true,
                quiet_epoch,
                quiet,
                ..Default::default()
            });
        }
        assert_eq!(s.generation, 3);
        assert!(s.import_apply_blocked().is_none());
        validated(&mut s, token.clone(), Ok(()));
        assert!(!s.library.exists());
        assert!(jobs.try_recv().is_err());
        assert!(token.load(Ordering::Acquire) && s.community.pending.is_none());
        assert_eq!(s.workspace, Workspace::Community);
        apply(&mut s);
        assert!(matches!(requests.try_recv(), Ok(Request::Import(..))));
    }

    #[test]
    fn save_apply_rechecks_guards_and_applies_validated_bytes_from_paused() {
        let tmp = tempfile::tempdir().unwrap();
        let (worker, jobs) = sync_channel(1);
        let (validator, requests) = sync_channel(1);
        let (live, _) = crate::live_preview::Control::channel();
        let mut s = Settings {
            library: tmp.path().join("local"),
            generation: 1,
            output: Some(papertoy_profile_store::DisplayTarget::All),
            playback: Playback::Paused,
            worker: Some(worker),
            validator: Some(validator),
            window_open: true,
            live_preview: Some(live),
            ..Default::default()
        };
        s.switch_workspace(Workspace::Community);
        select(&mut s, &CATALOG[0]);
        assert_eq!(
            s.live_generation.as_ref().unwrap().document,
            Document::Community("DriftField")
        );
        s.quiet = Quiet::Unavailable;
        apply(&mut s);
        assert!(s.community.notice.contains("Quiet"));
        s.quiet = Quiet::Off;
        s.status_kind = StatusKind::Pending;
        apply(&mut s);
        assert!(requests.try_recv().is_err());
        s.status_kind = StatusKind::Notice;
        let validate = |s: &mut Settings| {
            apply(s);
            let Request::Import(source, token) = requests.try_recv().unwrap() else {
                panic!()
            };
            assert_eq!(
                source.as_ref(),
                s.community.selected.unwrap().source.as_bytes()
            );
            token
        };
        let stale = validate(&mut s);
        select(&mut s, &CATALOG[1]);
        assert!(stale.load(Ordering::Acquire));
        let token = validate(&mut s);
        validated(&mut s, stale, Ok(()));
        validated(&mut s, token, Err("Invalid GLSL".into()));
        assert_eq!(s.community.notice, "Invalid GLSL");
        let token = validate(&mut s);
        s.quiet = Quiet::On;
        validated(&mut s, token, Ok(()));
        assert!(!s.library.exists() && jobs.try_recv().is_err());
        let token = validate(&mut s);
        validated(&mut s, token, Ok(()));
        let Job(_, Action::ExitQuietThen(inner), _) = jobs.try_recv().unwrap() else {
            panic!()
        };
        let Action::Apply(ShaderSource::Imported(path, digest), ..) = *inner else {
            panic!()
        };
        assert_eq!(s.workspace, Workspace::Local);
        assert_eq!(s.selected(), Some(&path));
        assert_eq!(path, s.library.join("JadeRibbons.glsl"));
        assert_eq!(fs::read_to_string(path).unwrap(), CATALOG[1].source);
        assert_eq!(digest, blake3::hash(CATALOG[1].source.as_bytes()));
    }
}
#[test]
fn feedback_catalog_is_searchable_and_contains_four_valid_distinct_graphs() {
    let ids: Vec<_> = search("multi-buffer RUNEPAPER").map(|s| s.id).collect();
    assert_eq!(
        ids,
        ["InkCurrents", "MossTuring", "PhosphorTrails", "RippleBasin"]
    );
    assert_eq!(search("single-pass").count(), 16);
    assert_eq!(
        search("morphogenesis multi-buffer").next().unwrap().id,
        "MossTuring"
    );
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        let bytes = favorite_bundle(id).unwrap();
        assert!(seen.insert(blake3::hash(bytes)));
        let (graph, payload) = crate::bundle::decode(bytes).unwrap();
        assert_eq!(graph.check(payload.len()).unwrap().buffers, 2);
        assert_eq!(graph.buffers[0].channels[0].source, "buffer:A");
        assert_eq!(graph.image.channels[1].source, "buffer:B");
    }
}
