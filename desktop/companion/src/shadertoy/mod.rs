// SPDX-License-Identifier: GPL-3.0-only
mod client;
mod compat;
mod key_store;

use crate::{
    Settings,
    catalog::Command,
    live_preview::Document,
    settings::{Page, Workspace},
    validator::Request,
};
use rune::{AppHandle, El, LiveRegion, ScrollSpec, TextEdit, col, row, text, tok::space};
use rune_kit::{Button, ButtonVariant, Kit, SegmentedControl, TextInput};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{SyncSender, TrySendError},
};

#[derive(Default)]
pub struct Browser {
    pub ui: Option<AppHandle<Settings>>,
    worker: Option<SyncSender<client::Search>>,
    pending: Option<Arc<AtomicBool>>,
    key_input: TextEdit,
    key: Option<String>,
    remembered: bool,
    query: TextEdit,
    sort: usize,
    submitted: Option<(String, usize)>,
    show_all: bool,
    cards: Vec<Arc<compat::Card>>,
    from: usize,
    next: usize,
    total: usize,
    skipped: usize,
    selected: Option<Arc<compat::Card>>,
    validation: Option<Arc<AtomicBool>>,
    submitted_validation: bool,
    validated: Option<blake3::Hash>,
    diagnostic: String,
    notice: String,
}

impl Browser {
    fn deselect(&mut self) {
        if let Some(token) = self.validation.take() {
            token.store(true, Ordering::Release)
        }
        self.selected = None;
        self.submitted_validation = false;
        self.validated = None;
        self.diagnostic.clear();
    }
    fn cancel(&mut self) {
        if let Some(token) = self.pending.take() {
            token.store(true, Ordering::Release)
        }
        self.notice.clear();
    }
    pub fn leave(&mut self) {
        self.cancel();
        self.deselect();
        self.key_input = TextEdit::default();
    }
    pub(super) fn pause_validation(&mut self) {
        if let Some(token) = self.validation.take() {
            token.store(true, Ordering::Release);
            // Keep the selected result for fresh validation. Replies from the
            // old page or Quiet epoch can no longer match.
            self.validation = Some(Arc::new(AtomicBool::new(false)));
            self.submitted_validation = false;
        }
    }
    fn search(&mut self, from: Option<usize>) -> Result<(), &'static str> {
        let key = self.key.clone().ok_or("Enter an API key first.")?;
        let query = self.query.text.trim().to_owned();
        if query.len() > 512 {
            return Err("Use a shorter search (512 bytes maximum).");
        }
        compat::classify(&query)?;
        if self.pending.is_some() {
            return Err("Search already in progress.");
        }
        if self.worker.is_none() {
            self.worker = Some(
                client::start(self.ui.clone().ok_or("Settings is not ready.")?)
                    .map_err(|_| "Cannot start search worker.")?,
            );
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let job = client::Search {
            key,
            query: query.clone(),
            sort: self.sort,
            from,
            cancelled: cancelled.clone(),
        };
        self.worker
            .as_ref()
            .unwrap()
            .try_send(job)
            .map_err(|_| "Finishing previous search. Try again shortly.")?;
        if from.is_none() {
            self.cards.clear();
            self.deselect();
            self.total = 0;
            self.from = 0;
            self.next = 0;
            self.skipped = 0;
            self.submitted = Some((query, self.sort));
        }
        self.pending = Some(cancelled);
        self.notice = "Searching Shadertoy…".into();
        Ok(())
    }
    fn finish(&mut self, token: Arc<AtomicBool>, result: Result<client::Page, &'static str>) {
        if !self
            .pending
            .as_ref()
            .is_some_and(|t| Arc::ptr_eq(t, &token))
        {
            return;
        }
        self.pending = None;
        match result {
            Err(e) => self.notice = e.into(),
            Ok(page) => {
                self.deselect();
                self.cards.clear();
                self.from = page.from;
                self.total = page.total;
                self.next = page.next;
                self.skipped = page.skipped;
                self.notice.clear();
                for card in page.cards.into_iter().take(client::PAGE) {
                    if !self.cards.iter().any(|c| c.id == card.id) {
                        self.cards.push(card)
                    }
                }
            }
        }
    }
    pub fn submit_validation(&mut self, worker: Option<&SyncSender<Request>>) {
        if self.submitted_validation {
            return;
        }
        let Some(token) = self.validation.as_ref() else {
            return;
        };
        let Some(source) = self
            .selected
            .as_ref()
            .and_then(|c| c.artifact.as_ref().map(compat::Artifact::shared))
        else {
            return;
        };
        match worker.map(|tx| tx.try_send(Request::Import(source, token.clone()))) {
            Some(Ok(())) => self.submitted_validation = true,
            Some(Err(TrySendError::Full(_))) => (), // retried on the next validator completion
            _ => {
                self.validation = None;
                self.diagnostic = "Validator unavailable.".into()
            }
        }
    }
    pub fn validated(&mut self, token: Arc<AtomicBool>, result: Result<(), String>) {
        if !self
            .validation
            .as_ref()
            .is_some_and(|t| Arc::ptr_eq(t, &token))
        {
            return;
        }
        self.validation = None;
        match result {
            Ok(()) => {
                self.validated = self
                    .selected
                    .as_ref()
                    .and_then(|c| c.artifact.as_ref())
                    .map(|src| blake3::hash(src.bytes()));
                self.diagnostic.clear();
            }
            Err(e) => self.diagnostic = e,
        }
    }
    pub fn preview(&self) -> Option<(Document, Option<&[u8]>)> {
        let card = self.selected.as_ref()?;
        Some((
            Document::Shadertoy {
                id: card.id.clone(),
                digest: self.validated?,
            },
            Some(card.artifact.as_ref()?.bytes()),
        ))
    }
}

pub fn enter(s: &mut Settings) {
    let b = &mut s.shadertoy;
    if b.key.is_none() {
        match key_store::load(&s.profile_dir) {
            Ok(key) => {
                b.remembered = key.is_some();
                b.key = key
            }
            Err(_) => b.notice = "Cannot read shadertoy.key. Check profile permissions.".into(),
        }
    }
}

fn use_key(s: &mut Settings, remember: bool) {
    let b = &mut s.shadertoy;
    let key = b.key_input.text.trim();
    let key = if key.is_empty() && remember {
        b.key.as_deref().unwrap_or("")
    } else {
        key
    };
    if !key_store::valid(key) {
        b.notice = "Enter a valid API key.".into();
        return;
    }
    if remember && key_store::store(&s.profile_dir, Some(key)).is_err() {
        b.notice = "Could not remember the key. Check profile permissions.".into();
        return;
    }
    b.key = Some(key.into());
    b.remembered = remember;
    b.key_input = TextEdit::default();
    b.cancel();
}
fn forget(s: &mut Settings) {
    let b = &mut s.shadertoy;
    b.cancel();
    b.key = None;
    b.remembered = false;
    b.key_input = TextEdit::default();
    b.notice = if key_store::store(&s.profile_dir, None).is_ok() {
        "Key forgotten."
    } else {
        "Session cleared. Could not remove shadertoy.key; check profile permissions."
    }
    .into();
}
fn search(s: &mut Settings, from: Option<usize>) {
    if let Err(e) = s.shadertoy.search(from) {
        s.shadertoy.notice = e.into()
    }
    s.sync_live_preview();
}
fn select(s: &mut Settings, card: Arc<compat::Card>) {
    let b = &mut s.shadertoy;
    b.deselect();
    if card.artifact.is_some() {
        b.validation = Some(Arc::new(AtomicBool::new(false)));
        b.diagnostic = "Validating…".into();
    }
    b.selected = Some(card);
    s.request_preview();
}
pub(super) fn apply_enabled(s: &Settings) -> bool {
    s.shadertoy
        .selected
        .as_ref()
        .is_some_and(|card| card.artifact.is_some())
        && s.shadertoy.validated.is_some()
        && s.import_apply_blocked().is_none()
}

pub(super) fn save(s: &mut Settings, apply: bool) {
    if s.page != Page::Wallpaper || s.workspace != Workspace::Shadertoy {
        return;
    }
    if apply && let Some(reason) = s.import_apply_blocked() {
        s.shadertoy.notice = reason.into();
        return;
    }
    let b = &mut s.shadertoy;
    let (Some(card), Some(digest)) = (&b.selected, b.validated) else {
        return;
    };
    match card.save(&s.library) {
        Ok(path) => {
            b.notice = format!("Saved {}. Wallpaper unchanged.", path.display());
            if apply {
                s.apply_import(path, digest);
            }
            s.catalog_command(Command::Open);
        }
        Err(e) => b.notice = format!("Cannot save to Library: {e}"),
    }
}

pub fn view(s: &Settings, k: &Kit, wide: bool) -> El {
    let b = &s.shadertoy;
    let note = |t: &str| text(t).wrap().font(k.ty.ui).color(k.c.text_muted);
    let line = || row().items_center().gap(space::S2).flex_wrap();
    let action = |label: &'static str, disabled: bool, f: fn(&mut Settings)| {
        Button::new(label)
            .variant(ButtonVariant::Neutral)
            .disabled(disabled)
            .on_press(f)
            .build(k)
            .key(label)
            .press_on_return()
    };
    let busy = b.pending.is_some();
    let can_page = !busy
        && b.submitted
            .as_ref()
            .is_some_and(|(q, i)| q == b.query.text.trim() && *i == b.sort);
    let mut panel = col()
        .gap(space::S2)
        .w_full()
        .child(note("Live browsing requires a personal Shadertoy API key. Community works offline without a key."))
        .child(note(
            "Uses the Shadertoy.com API. Only shaders published as Public + API appear here.",
        ))
        .child(
            line()
                .child(
                    TextInput::new(&b.key_input)
                        .secure()
                        .label("Shadertoy API key")
                        .placeholder(if b.remembered {
                            "Remembered key"
                        } else if b.key.is_some() {
                            "Session key active"
                        } else {
                            "API key"
                        })
                        .on_edit(|s: &mut Settings| &mut s.shadertoy.key_input)
                        .build(k)
                        .key("shadertoy-key"),
                )
                .child(action("Use for session", false, |s| use_key(s, false)))
                .child(action("Remember key", false, |s| use_key(s, true)))
                .child(action("Forget key", false, forget)),
        )
        .child(
            TextInput::new(&b.query)
                .label("Search Shadertoy")
                .placeholder("Keyword, id:Abc123 or Shadertoy URL")
                .on_edit(|s: &mut Settings| &mut s.shadertoy.query)
                .on_submit(|s: &mut Settings, _| search(s, None))
                .build(k)
                .key("shadertoy-search")
                .w_full(),
        )
        .child(
            line()
                .child(
                    SegmentedControl::new(&["Popular", "Newest", "Love"], Some(b.sort))
                        .label("Sort shaders")
                        .fit()
                        .on_pick(|s: &mut Settings, i, _| s.shadertoy.sort = i)
                        .build(k)
                        .key("shadertoy-sort"),
                )
                .child(
                    Button::new("Compatible only")
                        .pressed(!b.show_all)
                        .on_press(|s: &mut Settings| s.shadertoy.show_all = !s.shadertoy.show_all)
                        .build(k)
                        .key("Compatible only")
                        .press_on_return(),
                )
                .child(action("Search", busy, |s| search(s, None))),
        )
        .child(
            line()
                .child(action("Previous page", !can_page || b.from == 0, |s| {
                    search(s, Some(s.shadertoy.from.saturating_sub(client::PAGE)))
                }))
                .child(note(&format!(
                    "Page {} · {} checked · {} found · {} malformed",
                    b.from / client::PAGE + 1,
                    b.next - b.from,
                    b.total,
                    b.skipped
                )))
                .child(action("Next page", !can_page || b.next >= b.total, |s| {
                    search(s, Some(s.shadertoy.next))
                })),
        );
    if !b.notice.is_empty() {
        panel = panel.child(note(&b.notice).live_region(LiveRegion::Polite))
    }
    if !busy && b.next > b.from && !b.show_all && !b.cards.iter().any(|c| c.artifact.is_some()) {
        panel = panel.child(note(
            "No compatible shaders in these results. Turn off Compatible only to see why.",
        ));
    }
    let mut list = col().w_full().gap(space::S1);
    for card in b
        .cards
        .iter()
        .filter(|c| b.show_all || c.artifact.is_some())
    {
        let selected = b.selected.as_ref().is_some_and(|c| c.id == card.id);
        let badge = if selected && b.validated.is_some() {
            "Validated"
        } else {
            &card.badge
        };
        let item = card.clone();
        list = list
            .child(
                Button::new(format!("{} · {}", card.title, card.author))
                    .pressed(selected)
                    .on_press(move |s: &mut Settings| select(s, item.clone()))
                    .build(k)
                    .key(format!("shader-{}", card.id))
                    .w_full()
                    .justify_start()
                    .press_on_return(),
            )
            .child(note(badge));
    }
    let list = col()
        .min_w(0.)
        .max_h(360.)
        .scroll(ScrollSpec::default())
        .child(list);
    let mut detail = col().min_w(0.).gap(space::S2);
    if let Some(card) = &b.selected {
        detail = detail
            .child(
                text(format!("{} · {}", card.title, card.author))
                    .wrap()
                    .font(k.ty.body_medium)
                    .color(k.c.text_base),
            )
            .child(note(if b.validated.is_some() {
                "Validated"
            } else {
                &card.badge
            }))
            .children(
                (b.validated.is_some() && card.badge != "Likely compatible")
                    .then(|| note(&card.badge)),
            )
            .child(note(&format!("{}{}", compat::VIEW, card.id)))
            .child(note(&card.license));
        if !b.diagnostic.is_empty() {
            detail = detail.child(note(&b.diagnostic).live_region(LiveRegion::Polite))
        }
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
            detail = detail.child(note(&s.preview_notice))
        }
        if card.artifact.is_some() {
            let intent = s.apply_intent();
            detail = detail.child(
                line()
                    .child(action("Save to Library", b.validated.is_none(), |s| {
                        save(s, false)
                    }))
                    .child(
                        Button::new(s.save_apply_label())
                            .variant(ButtonVariant::Neutral)
                            .disabled(!apply_enabled(s))
                            .on_press(move |s: &mut Settings| {
                                if s.apply_intent() == intent {
                                    save(s, true);
                                }
                            })
                            .build(k)
                            .key("Save & Apply")
                            .press_on_return(),
                    ),
            );
            if let Some(reason) = s.import_apply_blocked() {
                detail = detail.child(note(reason))
            }
        }
    } else {
        detail=detail.child(note("Select a compatible shader for a silent preview. Only saved shaders are available offline."));
    }
    panel.child(if wide {
        row()
            .items_start()
            .gap(space::S3)
            .child(list.w(0.).grow(1.))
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
    use crate::controller::{Action, Job, Playback, Quiet, ShaderSource};
    use serde_json::json;
    use std::{fs, sync::mpsc::sync_channel};

    fn fixture() -> Arc<compat::Card> {
        Arc::new(compat::parse(json!({"info":{"id":"abc123","name":"Storm","username":"Jane"},
            "renderpass":[{"type":"image","inputs":[],"code":"// original\nvoid mainImage(out vec4 c, in vec2 p) {c=vec4(1.);}"}]}),"abc123").unwrap())
    }

    #[test]
    fn hidden_pages_reject_old_shadertoy_validation_and_resume_with_a_fresh_token() {
        for page in [Page::AppSettings, Page::Experimental] {
            let tmp = tempfile::tempdir().unwrap();
            let (validator, requests) = sync_channel(1);
            let (worker, jobs) = sync_channel(1);
            let mut s = Settings {
                profile_dir: tmp.path().join("profile"),
                library: tmp.path().join("library"),
                generation: 1,
                window_open: true,
                validator: Some(validator),
                worker: Some(worker),
                output: Some(papertoy_profile_store::DisplayTarget::All),
                ..Default::default()
            };
            s.switch_workspace(Workspace::Shadertoy);
            let card = fixture();
            select(&mut s, card.clone());
            let Request::Import(_, old) = requests.try_recv().unwrap() else {
                panic!()
            };
            s.switch_page(page);
            assert!(old.load(Ordering::Acquire));
            assert!(requests.try_recv().is_err());
            s.shadertoy.validated(old.clone(), Ok(()));
            save(&mut s, true);
            assert!(!s.library.exists() && jobs.try_recv().is_err());
            s.switch_page(Page::Wallpaper);
            let Request::Import(_, fresh) = requests.try_recv().unwrap() else {
                panic!()
            };
            assert!(!Arc::ptr_eq(&old, &fresh));
            assert!(Arc::ptr_eq(s.shadertoy.selected.as_ref().unwrap(), &card));
            s.shadertoy.validated(old, Ok(()));
            assert!(s.shadertoy.validated.is_none());
            s.shadertoy.validated(fresh, Ok(()));
            assert!(s.shadertoy.validated.is_some());
        }
    }

    #[test]
    fn session_key_is_not_persisted_and_remember_is_explicit() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = Settings {
            profile_dir: tmp.path().join("profile"),
            ..Default::default()
        };
        s.switch_workspace(Workspace::Shadertoy);
        s.shadertoy.key_input = TextEdit::new("TestSecret");
        use_key(&mut s, false);
        assert!(!s.profile_dir.exists());
        assert!(s.shadertoy.key_input.text.is_empty());
        s.switch_workspace(Workspace::Local);
        s.switch_workspace(Workspace::Shadertoy);
        assert_eq!(s.shadertoy.key.as_deref(), Some("TestSecret"));
        use_key(&mut s, true);
        assert_eq!(fs::read_dir(&s.profile_dir).unwrap().count(), 1);
        assert_eq!(key_store::load(&s.profile_dir).unwrap(), s.shadertoy.key);
        forget(&mut s);
        assert_eq!(fs::read_dir(&s.profile_dir).unwrap().count(), 0);
        assert!(s.shadertoy.key.is_none() && s.shadertoy.worker.is_none());
    }

    #[test]
    #[ignore = "set PAPERTOY_TEST_STILL_HELPER to the packaged libexec/validate-glsl"]
    fn packaged_helper_validates_and_renders_attributed_memory_only_source() {
        use crate::validator::{StillPreview, preview, validate_import};
        let helper =
            std::path::PathBuf::from(std::env::var_os("PAPERTOY_TEST_STILL_HELPER").unwrap());
        let card = fixture();
        let source = card.artifact.as_ref().unwrap().bytes();
        let token = AtomicBool::new(false);
        validate_import(&helper, source, &token).unwrap();
        let document = Document::Shadertoy {
            id: card.id.clone(),
            digest: blake3::hash(&source),
        };
        let frame = preview(&helper, &StillPreview::new(document, Some(source))).unwrap();
        assert_eq!(frame.len(), 384 * 216 * 4);
        assert!(
            validate_import(&helper, b"void mainImage(", &token)
                .unwrap_err()
                .starts_with("Invalid GLSL")
        );
    }

    #[test]
    fn pagination_replaces_large_cards_and_releases_selection() {
        let (tx, rx) = sync_channel(1);
        let mut browser = Browser {
            worker: Some(tx),
            key: Some("fixture".into()),
            ..Default::default()
        };
        for (i, from) in [0, 12, 24, 36, 48, 36, 24, 12, 0].into_iter().enumerate() {
            browser.search((i != 0).then_some(from)).unwrap();
            let request = rx.recv().unwrap();
            assert_eq!(request.from.unwrap_or(0), from);
            let old = browser.selected.as_ref().map(Arc::downgrade);
            let cards = (from..from + client::PAGE)
                .map(|index| {
                    let mut card = Arc::try_unwrap(fixture()).ok().unwrap();
                    card.id = format!("abc{index:03}");
                    card.artifact = Some(compat::Artifact::Glsl(Arc::from("x".repeat(512 * 1024))));
                    Arc::new(card)
                })
                .collect();
            browser.finish(
                request.cancelled,
                Ok(client::Page {
                    cards,
                    from,
                    total: 60,
                    next: from + client::PAGE,
                    skipped: 0,
                }),
            );
            assert_eq!(browser.cards.len(), 12);
            assert_eq!(browser.from, from);
            assert!(browser.selected.is_none());
            assert!(old.is_none_or(|card| card.upgrade().is_none()));
            browser.selected = Some(browser.cards[0].clone());
        }
        browser.search(Some(12)).unwrap();
        browser.finish(rx.recv().unwrap().cancelled, Err("offline"));
        assert_eq!(browser.from, 0);
        assert_eq!(browser.cards.len(), 12);
        assert!(browser.selected.is_some());
    }
    #[test]
    fn imported_audio_texture_respects_explicit_wallpaper_audio_preferences() {
        use papertoy_profile_store::AudioMode;
        for audio in [
            AudioMode::Off,
            AudioMode::SystemPlayback,
            AudioMode::Microphone,
            AudioMode::SystemAndMicrophone,
        ] {
            for kind in ["music", "mic"] {
                check_imported_audio(kind, audio);
            }
        }
    }
    fn check_imported_audio(kind: &str, audio: papertoy_profile_store::AudioMode) {
        let tmp = tempfile::tempdir().unwrap();
        let profile_dir = tmp.path().join("profile");
        let mut audio_preferences = crate::audio_preferences::Store::load(&profile_dir);
        let global = crate::audio_preferences::Global {
            audio,
            ..Default::default()
        };
        audio_preferences.save_global(global.clone()).unwrap();
        let (tx, requests) = sync_channel(1);
        let (worker, jobs) = sync_channel(1);
        let mut s = Settings {
            window_open: true,
            library: tmp.path().join("library"),
            profile_dir,
            supports_wallpaper_audio: true,
            audio_preferences,
            generation: 1,
            worker: Some(worker),
            validator: Some(tx),
            output: Some(papertoy_profile_store::DisplayTarget::All),
            ..Default::default()
        };
        s.load_audio(global.clone());
        s.switch_workspace(Workspace::Shadertoy);
        let card = compat::parse(
            json!({
                "info":{"id":"abc123","name":"Storm","username":"Jane"},
                "renderpass":[{"type":"image","inputs":[{"ctype":kind,"channel":0}],"code":"draw"}]
            }),
            "abc123",
        )
        .unwrap();
        select(&mut s, Arc::new(card));
        let Request::Import(bytes, token) = requests.try_recv().unwrap() else {
            panic!()
        };
        save(&mut s, true);
        assert!(!s.library.exists());
        s.shadertoy.validated(token, Ok(()));
        save(&mut s, false);
        assert_eq!(
            fs::read(s.library.join("Storm - abc123.ptbundle")).unwrap(),
            &*bytes
        );
        save(&mut s, true);
        let Job(_, Action::Apply(ShaderSource::Imported(path, digest), _, _, mode, ..), _) =
            jobs.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(mode, audio);
        assert_eq!(s.audio_preferences.global(), Some(global));
        assert_eq!(path, s.library.join("Storm - abc123-2.ptbundle"));
        assert_eq!(digest, blake3::hash(&bytes));
        assert_eq!(fs::read(path).unwrap(), &*bytes);
    }
    #[test]
    fn live_preview_toggle_preserves_the_selected_shadertoy_result() {
        let (control, _) = crate::live_preview::Control::channel();
        let (validator, requests) = sync_channel(1);
        let mut s = Settings {
            window_open: true,
            preview_enabled: true,
            live_preview: Some(control),
            validator: Some(validator),
            ..Default::default()
        };
        let card = fixture();
        s.switch_workspace(Workspace::Shadertoy);
        s.shadertoy.cards.push(card.clone());
        select(&mut s, card.clone());
        let Request::Import(_, token) = requests.try_recv().unwrap() else {
            panic!("selection did not request validation");
        };
        s.shadertoy.validated(token, Ok(()));
        s.sync_live_preview();
        let document = s.shadertoy.preview().unwrap().0;
        let mut rt = rune::Runtime::new(
            s,
            crate::settings::view,
            (900., 650.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        assert!(rt.state.live_generation.is_some());
        for still in [true, false] {
            let (x, y) = rt.find("Live preview").expect("Shadertoy preview toggle");
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
            assert_eq!(rt.state.workspace, Workspace::Shadertoy);
            assert!(Arc::ptr_eq(
                rt.state.shadertoy.selected.as_ref().unwrap(),
                &card
            ));
            assert!(rt.find("shadertoy-search").is_some());
            if still {
                assert!(rt.state.live_generation.is_none());
                assert!(
                    matches!(requests.try_recv(), Ok(Request::Preview(req)) if req.document == document)
                );
            } else {
                assert_eq!(
                    rt.state.live_generation.as_ref().unwrap().document,
                    document
                );
            }
        }
    }

    #[test]
    fn selection_only_validates_preview_and_saves_the_exact_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let (tx, requests) = sync_channel(1);
        let (worker, jobs) = sync_channel(1);
        let (control, _) = crate::live_preview::Control::channel();
        let mut s = Settings {
            window_open: true,
            library: tmp.path().join("library"),
            profile_dir: tmp.path().join("profile"),
            playback: Playback::Running,
            generation: 1,
            worker: Some(worker),
            validator: Some(tx),
            live_preview: Some(control),
            output: Some(papertoy_profile_store::DisplayTarget::All),
            ..Default::default()
        };
        s.switch_workspace(Workspace::Shadertoy);
        assert!(s.shadertoy.worker.is_none() && !s.shadertoy.show_all);
        let card = fixture();
        let token = Arc::new(AtomicBool::new(false));
        s.shadertoy.pending = Some(token.clone());
        s.shadertoy.finish(
            token,
            Ok(client::Page {
                cards: vec![card.clone()],
                from: 0,
                total: 1,
                next: 1,
                skipped: 0,
            }),
        );
        assert!(requests.try_recv().is_err() && s.live_generation.is_none());
        select(&mut s, card.clone());
        let Request::Import(source, token) = requests.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(&*source, card.artifact.as_ref().unwrap().bytes());
        assert!(s.live_generation.is_none());
        s.shadertoy.validated(token, Ok(()));
        s.sync_live_preview();
        let digest = blake3::hash(&source);
        assert_eq!(
            s.live_generation.as_ref().unwrap().document,
            Document::Shadertoy {
                id: card.id.clone(),
                digest
            }
        );
        let same = s
            .live_preview
            .as_ref()
            .unwrap()
            .set(Some((
                Document::Shadertoy {
                    id: card.id.clone(),
                    digest,
                },
                Some(&source),
                crate::live_preview::Mode::Silent,
            )))
            .unwrap();
        assert!(Arc::ptr_eq(&same, s.live_generation.as_ref().unwrap()));
        assert!(jobs.try_recv().is_err() && s.playback == Playback::Running && !s.library.exists());
        s.quiet = Quiet::Unavailable;
        s.playback = Playback::Paused;
        save(&mut s, true);
        assert!(!s.library.exists() && jobs.try_recv().is_err());
        s.quiet = Quiet::On;
        save(&mut s, false);
        assert!(jobs.try_recv().is_err() && s.draft.is_none());
        assert_eq!(
            fs::read(s.library.join("Storm - abc123.glsl")).unwrap(),
            source.as_ref()
        );
        save(&mut s, true);
        let Job(_, Action::ExitQuietThen(inner), _) = jobs.try_recv().unwrap() else {
            panic!()
        };
        let Action::Apply(ShaderSource::Imported(path, expected), ..) = *inner else {
            panic!()
        };
        assert_eq!(path, s.library.join("Storm - abc123-2.glsl"));
        assert_eq!(s.selected(), Some(&path));
        assert_eq!(expected, digest);
        assert_eq!(fs::read(path).unwrap(), source.as_ref());
    }

    #[test]
    fn late_success_cannot_validate_across_a_quiet_cycle() {
        use crate::controller::Report;

        let (tx, rx) = sync_channel(1);
        let mut s = Settings {
            validator: Some(tx),
            quiet: Quiet::On,
            quiet_epoch: 1,
            ..Default::default()
        };
        s.switch_workspace(Workspace::Shadertoy);
        select(&mut s, fixture());
        let Request::Import(_, stale) = rx.try_recv().unwrap() else {
            panic!()
        };
        let mut tokens = Vec::new();
        for (quiet, quiet_epoch) in [(Quiet::Off, 2), (Quiet::On, 3)] {
            s.report(Report {
                quiet,
                quiet_epoch,
                quiet_event: true,
                ..Default::default()
            });
            s.sync_live_preview();
            let Request::Import(_, token) = rx.try_recv().unwrap() else {
                panic!()
            };
            tokens.push(token);
        }
        let fresh = tokens.pop().unwrap();
        for stale in [stale, tokens.pop().unwrap()] {
            assert!(stale.load(Ordering::Acquire));
            s.shadertoy.validated(stale, Ok(()));
        }
        assert!(s.shadertoy.validated.is_none() && s.shadertoy.preview().is_none());
        assert!(!fresh.load(Ordering::Acquire));
        s.shadertoy.validated(fresh, Ok(()));
        assert!(s.shadertoy.validated.is_some());
        assert!(s.live_generation.is_none());
    }

    #[test]
    fn cancelled_results_and_diagnostics_cannot_cross_generations() {
        let (tx, rx) = sync_channel(1);
        let mut s = Settings {
            validator: Some(tx),
            ..Default::default()
        };
        s.switch_workspace(Workspace::Shadertoy);
        select(&mut s, fixture());
        let Request::Import(_, stale) = rx.try_recv().unwrap() else {
            panic!()
        };
        select(&mut s, fixture());
        assert!(stale.load(Ordering::Acquire));
        s.shadertoy.validated(stale, Ok(()));
        assert!(s.shadertoy.validated.is_none());
        let Request::Import(_, active) = rx.try_recv().unwrap() else {
            panic!()
        };
        s.shadertoy.validated(active, Err("remote error".into()));
        assert_eq!(s.shadertoy.diagnostic, "remote error");
        let pending = Arc::new(AtomicBool::new(false));
        s.shadertoy.pending = Some(pending.clone());
        s.preview_window_closed();
        assert!(pending.load(Ordering::Acquire));
        s.shadertoy.finish(pending, Err("stale"));
        assert!(s.shadertoy.notice.is_empty() && s.workspace == Workspace::Local);
    }
}
