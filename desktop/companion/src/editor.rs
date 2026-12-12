//! A new document is not a wallpaper draft. Only Save touches the library.
use crate::live_preview::Document;
use crate::settings::Settings;
use crate::shader_files::{self, Snapshot};
use rune::tok::{space, type_};
use rune::{El, LiveRegion, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, CodeEditor, ControlSize, Kit, TextInput};
use std::{
    fs,
    io::{self, Write},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

const TEMPLATE: &str = include_str!("new-shader.glsl");
const NAME_HELP: &str = "Use 1–80 characters: A–Z, a–z, digits, spaces, hyphens or underscores. Start with a letter or digit. No trailing space or .glsl extension.";

#[derive(Clone)]
enum Leave {
    Library,
    Quit,
    Select(PathBuf),
    Pipes,
}

pub struct Editor {
    pub open: bool,
    name: TextEdit,
    source: TextEdit,
    copy_source: Option<Arc<str>>,
    copy_path: Option<Arc<PathBuf>>,
    original: Option<Snapshot>,
    confirm_move: bool,
    leave: Option<Leave>,
    notice: String,
    request: Option<Arc<str>>,
    validation: String,
}
impl Default for Editor {
    fn default() -> Self {
        Self {
            open: false,
            name: TextEdit::new(""),
            source: TextEdit::new(TEMPLATE),
            copy_source: None,
            copy_path: None,
            original: None,
            confirm_move: false,
            leave: None,
            notice: String::new(),
            request: None,
            validation: String::new(),
        }
    }
}
impl Editor {
    pub(super) fn is_copy(&self) -> bool {
        self.copy_path.is_some()
    }
    pub(super) fn matches(&self, path: &PathBuf) -> bool {
        self.copy_path.as_deref() == Some(path)
    }
    pub fn begin_new(&mut self) {
        *self = Self {
            open: true,
            ..Self::default()
        };
    }

    pub fn preview_source(&self, available: Option<&PathBuf>) -> Option<(Document, &str)> {
        if !self.open {
            return None;
        }
        if let Some(path) = &self.copy_path {
            if available == Some(path.as_ref())
                && self.copy_source.as_deref() != Some(self.source.text.as_str())
            {
                return Some((Document::Library(path.as_ref().clone()), &self.source.text));
            }
        } else {
            // A catalog rescan can pick a first library file while this New
            // document is open. Only closing or switching ends its preview.
            return Some((Document::New, &self.source.text));
        }
        None
    }

    pub fn invalidate(&mut self) {
        self.confirm_move = false;
        self.request = None;
        self.validation.clear();
    }
    pub fn validated(&mut self, source: Arc<str>, result: String) {
        if self.open
            && self
                .request
                .as_ref()
                .is_some_and(|r| Arc::ptr_eq(r, &source))
            && self.source.text == &*source
        {
            self.request = None;
            self.validation = result;
        }
    }
    pub fn formatted(&mut self, source: Arc<str>, result: Result<String, String>) -> bool {
        if !self.open
            || !self
                .request
                .as_ref()
                .is_some_and(|r| Arc::ptr_eq(r, &source))
            || self.source.text != &*source
        {
            return false;
        }
        self.request = None;
        match result {
            Ok(text) if self.source.text != text => {
                self.source.undo_group(|edit| {
                    edit.set_selection(0, edit.text.len());
                    edit.insert(&text);
                });
                self.validation = "Formatted the draft. Nothing saved or applied.".into();
                true
            }
            Ok(_) => {
                self.validation = "This draft is already formatted.".into();
                false
            }
            Err(message) => {
                self.validation = message;
                false
            }
        }
    }
    pub fn dirty(&self) -> bool {
        !self.name.text.is_empty()
            || self.source.text != self.copy_source.as_deref().unwrap_or(TEMPLATE)
    }
}

pub fn open_copy(
    s: &mut Settings,
    tx: &mut Tx,
    path: Arc<PathBuf>,
    snapshot: io::Result<Snapshot>,
) {
    if !s
        .copy_request
        .as_ref()
        .is_some_and(|active| Arc::ptr_eq(active, &path))
    {
        return;
    }
    s.copy_request = None;
    let focus = std::mem::take(&mut s.copy_focus);
    if s.available() != Some(path.as_ref()) || s.editor.open || s.folders.open {
        s.copy_notice.clear();
        return;
    }
    match snapshot.and_then(|snapshot| Ok((snapshot.source()?.to_owned(), snapshot))) {
        Ok((source, snapshot)) => {
            s.copy_notice.clear();
            s.editor = Editor {
                copy_source: Some(Arc::from(source.as_str())),
                copy_path: Some(path),
                original: Some(snapshot),
                source: TextEdit::new(source),
                open: true,
                ..Editor::default()
            };
            if focus && s.window_open && s.page == crate::settings::Page::Library {
                tx.focus("shader-source", true);
                tx.scroll_into_view("shader-source");
            }
        }
        Err(error) => {
            s.copy_notice = format!("Cannot open {} for editing: {error}", path.display());
        }
    }
}

pub(super) fn select_pipes(s: &mut Settings, tx: &mut Tx) {
    if s.editor.open && s.editor.dirty() {
        request_leave(s, tx, Leave::Pipes)
    } else {
        s.choose_pipes()
    }
}
pub(super) fn select(s: &mut Settings, tx: &mut Tx, path: PathBuf) {
    if !s.editor.open || !s.editor.dirty() {
        s.choose_shader(path);
    } else if s.selected() != Some(&path) {
        request_leave(s, tx, Leave::Select(path));
    }
}

// Pin the open directory for both paths. A renamed folder cannot redirect
// either end of publication, and a directory entry at the destination is never followed.
pub(crate) fn create(root: &Path, stem: &str, source: &str) -> io::Result<()> {
    if source.is_empty() || source.len() > crate::validator::MAX_SOURCE || source.contains('\0') {
        return Err(io::Error::other(
            "Expected 1..1048576 bytes of plain GLSL without NUL.",
        ));
    }
    create_file(root, stem, source.as_bytes(), "glsl")
}
pub(crate) fn create_bundle(root: &Path, stem: &str, bytes: &[u8]) -> io::Result<()> {
    crate::bundle::decode(bytes)?;
    create_file(root, stem, bytes, "ptbundle")
}
fn create_file(root: &Path, stem: &str, source: &[u8], ext: &str) -> io::Result<()> {
    if stem.len() > 80
        || !stem.starts_with(|c: char| c.is_ascii_alphanumeric())
        || stem.ends_with(' ')
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" -_".contains(&b))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, NAME_HELP));
    }
    // An existing non-directory at the root isn't a shader-name collision.
    fs::create_dir_all(root)
        .map_err(|e| io::Error::other(format!("Cannot open the library folder: {e}")))?;
    let dir = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root)?;
    let directory = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    file.write_all(source)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(directory.join(format!("{stem}.{ext}")))
        .map_err(|e| e.error)?;
    Ok(())
}

fn finish(s: &mut Settings, tx: &mut Tx, target: Leave) {
    let copied = s.editor.copy_source.is_some();
    if copied && s.available() == s.editor.copy_path.as_deref() {
        // Once the copy is closed, don't leave its last frame over the original.
        s.reset_preview();
    }
    s.editor = Editor::default();
    s.sync_live_preview();
    if matches!(target, Leave::Library) {
        s.sync_editor(false);
    }
    match target {
        Leave::Library if copied && s.available().is_some() => tx.focus("Edit Shader", true),
        Leave::Library => tx.focus("New Shader", true),
        Leave::Quit => tx.quit(),
        Leave::Pipes => s.choose_pipes(),
        Leave::Select(path) => {
            let key = path.to_string_lossy().into_owned();
            s.choose_shader(path);
            tx.scroll_into_view(key.clone());
            tx.focus(key, true);
        }
    }
}
fn request_leave(s: &mut Settings, tx: &mut Tx, target: Leave) {
    s.editor.invalidate();
    if s.editor.dirty() {
        s.page = crate::settings::Page::Library;
        s.shadertoy.leave();
        // The folder manager replaces the Library view, including the prompt.
        // Reveal the confirmation without discarding either draft.
        s.folders.open = false;
        s.editor.open = true;
        s.editor.leave = Some(target);
        s.sync_live_preview();
        tx.focus("keep-editing", true);
        tx.scroll_into_view("keep-editing");
    } else {
        finish(s, tx, target);
    }
}
pub fn request_quit(s: &mut Settings, tx: &mut Tx) {
    request_leave(s, tx, Leave::Quit);
}
fn validate(s: &mut Settings, _: &mut Tx) {
    if s.editor.request.is_some() {
        return;
    }
    if s.editor.source.text.len() > crate::validator::MAX_SOURCE {
        s.editor.validation = "Source exceeds the 1 MiB validation limit.".into();
        return;
    }
    let snapshot: Arc<str> = Arc::from(s.editor.source.text.as_str());
    if s.validator.as_ref().is_some_and(|worker| {
        worker
            .try_send(crate::validator::Request::Validate(snapshot.clone()))
            .is_ok()
    }) {
        s.editor.request = Some(snapshot);
        s.editor.validation = "Validating unsaved source…".into();
    } else {
        s.editor.validation = "Validation unavailable. Try again shortly.".into();
    }
}
fn format(s: &mut Settings, _: &mut Tx) {
    if s.editor.request.is_some() {
        return;
    }
    if s.editor.source.text.len() > crate::validator::MAX_SOURCE {
        s.editor.validation = "Source exceeds the 1 MiB formatting limit.".into();
        return;
    }
    let snapshot: Arc<str> = Arc::from(s.editor.source.text.as_str());
    if s.validator.as_ref().is_some_and(|worker| {
        worker
            .try_send(crate::validator::Request::Format(snapshot.clone()))
            .is_ok()
    }) {
        s.editor.request = Some(snapshot);
        s.editor.validation = "Formatting unsaved source…".into();
    } else {
        s.editor.validation = "Formatting unavailable. Try again shortly.".into();
    }
}
fn save(s: &mut Settings, tx: &mut Tx) {
    let stem = &s.editor.name.text;
    match create(&s.library, stem, &s.editor.source.text) {
        Ok(()) => {
            s.saved_shader_notice =
                format!("Saved {stem}.glsl to the library. Wallpaper unchanged.");
            // A first file in a previously empty library is not consent to select it.
            s.preserve_empty_draft = s.draft.is_none();
            finish(s, tx, Leave::Library);
        }
        Err(e) => {
            s.editor.notice = match e.kind() {
                io::ErrorKind::AlreadyExists => format!(
                    "{stem}.glsl already exists. Choose a different name; nothing was replaced."
                ),
                io::ErrorKind::InvalidInput => format!("Invalid file name. {e}"),
                _ => format!(
                    "Could not save in {}: {e}. Check that the folder is writable and try again.",
                    s.library.display()
                ),
            };
        }
    }
}

fn mutation_target(s: &Settings) -> Option<(&Path, &Path, &Snapshot)> {
    let path = s.editor.copy_path.as_deref()?;
    if s.available() != Some(path) {
        return None;
    }
    let snapshot = s
        .editor
        .original
        .as_ref()
        .filter(|snapshot| snapshot.writable())?;
    Some((s.folders.watched_parent(&s.library, path)?, path, snapshot))
}

fn save_existing(s: &mut Settings, _: &mut Tx) {
    let Some((root, path, snapshot)) = mutation_target(s) else {
        s.editor.notice =
            "The original is unavailable for editing. You can still save a copy.".into();
        return;
    };
    if s.editor.copy_source.as_deref() == Some(s.editor.source.text.as_str()) {
        return;
    }
    let path = path.to_path_buf();
    match shader_files::save(root, &path, snapshot, &s.editor.source.text) {
        Ok(snapshot) => {
            s.editor.original = Some(snapshot);
            s.editor.copy_source = Some(Arc::from(s.editor.source.text.as_str()));
            s.editor.name = TextEdit::new("");
            s.editor.notice.clear();
            s.editor.invalidate();
            s.mark_shader_saved(path);
        }
        Err(e) => {
            s.editor.notice =
                format!("Could not save: {e} Your draft is still open. To keep it, save a copy.");
        }
    }
}

pub(super) fn can_move(s: &Settings) -> bool {
    !s.editor.dirty() && mutation_target(s).is_some()
}

pub(super) fn confirm_move(s: &mut Settings, tx: &mut Tx) {
    if can_move(s) {
        s.editor.confirm_move = true;
        tx.focus("cancel-move-shader", true);
        tx.scroll_into_view("cancel-move-shader");
    }
}

fn move_shader(s: &mut Settings, tx: &mut Tx) {
    s.editor.confirm_move = false;
    if !can_move(s) {
        return;
    }
    let Some((root, path, snapshot)) = mutation_target(s) else {
        return;
    };
    match shader_files::move_to_deleted(root, path, snapshot) {
        Ok(recovery) => {
            s.editor = Editor::default();
            s.mark_shader_removed(&recovery);
            tx.focus("Open in file browser", true);
            tx.scroll_into_view("Open in file browser");
        }
        Err(e) => s.editor.notice = format!("Could not move the shader: {e}"),
    }
}
fn action(
    k: &Kit,
    label: &'static str,
    key: &'static str,
    primary: bool,
    f: fn(&mut Settings, &mut Tx),
) -> El {
    Button::new(label)
        .variant(if primary {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Neutral
        })
        .control_size(ControlSize::Large)
        .on_press_tx(f)
        .build(k)
        .key(key)
        .press_on_return()
}
pub fn view(s: &Settings, k: &Kit, source_height: f32) -> El {
    let copying = s.editor.copy_source.is_some();
    let editable = mutation_target(s).is_some();
    let body = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_base);
    let mut page = col().w_full().py(space::S3).gap(space::S2).child(
        text(if copying {
            "Selected shader source"
        } else {
            "New Shader"
        })
        .role("heading")
        .font(type_::TITLE)
        .color(k.c.text_base),
    );
    if s.editor.confirm_move && can_move(s) {
        let (root, path, _) = mutation_target(s).expect("same selected shader");
        page = page.child(body(&format!(
            "Move {} into {}? You can move it back in the file browser. This won’t change the running wallpaper.",
            path.display(), root.join(".deleted").display(),
        ))).child(row().gap(space::S2).flex_wrap()
            .child(action(k, "Cancel", "cancel-move-shader", true, |s, tx| {
                s.editor.confirm_move = false;
                tx.focus("Move to .deleted", true);
                tx.scroll_into_view("Move to .deleted");
            }))
            .child(action(k, "Move shader", "confirm-move-shader", false, move_shader)));
    } else if let Some(target) = &s.editor.leave {
        page = page
            .child(body(
                "Discard your unsaved shader? Neither the file name nor the source has been saved.",
            ))
            .child(
                row()
                    .gap(space::S2)
                    .flex_wrap()
                    .child(action(k, "Keep editing", "keep-editing", true, |s, tx| {
                        s.editor.leave = None;
                        tx.focus("shader-source", true);
                    }))
                    .child(action(
                        k,
                        match target {
                            Leave::Library => "Discard and return",
                            Leave::Quit => "Discard and quit",
                            Leave::Pipes | Leave::Select(_) => "Discard and switch",
                        },
                        "discard",
                        false,
                        |s, tx| {
                            if let Some(target) = s.editor.leave.take() {
                                finish(s, tx, target);
                            }
                        },
                    )),
            );
    } else {
        page = page
            .child(
                TextInput::new(&s.editor.name)
                    .label("File name")
                    .description(NAME_HELP)
                    .placeholder("File name without .glsl")
                    .on_edit(|s: &mut Settings| &mut s.editor.name)
                    .on_change(|s: &mut Settings, _| s.editor.notice.clear())
                    .on_focus_change(|_: &mut Settings, focused, tx| {
                        if focused {
                            tx.scroll_into_view_in("library-page", "shader-name");
                        }
                    })
                    .build(k)
                    .key("shader-name")
                    .w_full(),
            )
            .child(
                CodeEditor::new(&s.editor.source)
                    .language("glsl")
                    .height(source_height)
                    .scroll_bar(true)
                    .label("Shader source")
                    .description(if copying && !editable {
                        "Multiline GLSL source. Tab moves to Save a copy."
                    } else {
                        "Multiline GLSL source. Tab moves to Save."
                    })
                    .indent_with_tab(false)
                    .on_edit(|s: &mut Settings| &mut s.editor.source)
                    .on_change(|s: &mut Settings, _| {
                        s.editor.invalidate();
                        s.sync_live_preview();
                    })
                    .on_focus_change(|_: &mut Settings, focused, tx| {
                        if focused {
                            tx.scroll_into_view_in("library-page", "shader-source");
                        }
                    })
                    .build(k)
                    .key("shader-source"),
            )
            .child(
                row()
                    .gap(space::S2)
                    .flex_wrap()
                    .child(action(
                        k,
                        if copying && !editable { "Save a copy" } else { "Save" },
                        "save-shader",
                        true,
                        if editable { save_existing } else { save },
                    ))
                    .children(editable.then(|| action(k, "Save a copy", "save-copy", false, save)))
                    .child(action(k, "Validate", "validate-shader", false, validate))
                    .children(
                        s.preview_enabled
                            .then(|| action(k, "Format GLSL", "format-shader", false, format)),
                    )
                    .child(action(
                        k,
                        "Back to library",
                        "editor-back",
                        false,
                        |s, tx| request_leave(s, tx, Leave::Library),
                    )),
            )
            .child(body(if editable {
                "Save updates the selected file. Enter a new file name to save a copy instead. Neither action changes the running wallpaper."
            } else if copying {
                "Save a copy creates a new file. The original and the wallpaper stay unchanged."
            } else {
                "Save creates a new file without changing the wallpaper."
            }))
            .child(
                body(&s.editor.validation)
                    .key("validation-result")
                    .live_region(LiveRegion::Polite),
            )
            .child(
                body(&s.editor.notice)
                    .key("editor-notice")
                    .live_region(LiveRegion::Polite),
            );
    }
    page.key("library-editor")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadertoy_switch_preserves_local_draft_dirty_text_and_diagnostics() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = Settings {
            window_open: true,
            profile_dir: tmp.path().join("profile"),
            draft: Some("/local.glsl".into()),
            ..Default::default()
        };
        s.editor.begin_new();
        s.editor.source = TextEdit::new("unsaved changes");
        s.editor.validation = "local diagnostic".into();
        for online in [true, false] {
            crate::shadertoy::switch(&mut s, online);
            assert!(s.editor.dirty() && s.editor.open);
            assert_eq!(s.editor.source.text, "unsaved changes");
            assert_eq!(s.editor.validation, "local diagnostic");
            assert_eq!(s.selected().unwrap(), Path::new("/local.glsl"));
        }
        assert!(!s.profile_dir.exists());
    }

    #[test]
    fn bundled_source_can_only_be_saved_as_a_personal_copy() {
        let Some(dir) = crate::catalog::EXAMPLES.map(Path::new) else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let path = dir.join("RuneDodeca.glsl");
        let mut s = Settings {
            library: tmp.path().into(),
            ..Default::default()
        };
        s.refresh(Arc::new(crate::catalog::Listing {
            files: vec![path.clone()],
            ..Default::default()
        }));
        let request = Arc::new(path.clone());
        s.copy_request = Some(request.clone());
        let mut tx = Tx::default();
        open_copy(&mut s, &mut tx, request, shader_files::read(dir, &path));
        assert!(s.editor.open && mutation_target(&s).is_none());
        s.editor.name = TextEdit::new("Personal");
        save(&mut s, &mut tx);
        assert_eq!(
            fs::read(tmp.path().join("Personal.glsl")).unwrap(),
            fs::read(path).unwrap()
        );
    }

    #[test]
    fn screensaver_rejects_dirty_editor_and_queues_only_the_selected_library_path() {
        use crate::catalog::Listing;
        use crate::controller::{Action, Job, Playback, Report};
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let current = PathBuf::from("/library/Tidelines.glsl");
        let mut s = Settings {
            confirmed_shader: Some(current.clone()),
            worker: Some(tx),
            generation: 1,
            status: "Wallpaper paused".into(),
            playback: Playback::Paused,
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec![current.clone()],
            ..Default::default()
        }));
        assert!(rx.try_recv().is_err(), "listing alone cannot queue a save");
        s.editor.begin_new();
        s.editor.source = TextEdit::new("// unsaved changes");
        s.use_as_screensaver();
        assert!(s.screensaver_notice.contains("discard your edits"));
        assert!(s.editor.dirty() && s.editor.open);
        assert_eq!(s.editor.source.text, "// unsaved changes");
        assert!(rx.try_recv().is_err());
        s.editor = Default::default();
        s.use_as_screensaver();
        s.use_as_screensaver();
        assert!(
            matches!(rx.try_recv(), Ok(Job(2, Action::UseAsScreensaver(path), _)) if path == current)
        );
        assert!(rx.try_recv().is_err());
        // A renderer event may arrive while the save is pending. It still
        // belongs to the current wallpaper request, not the screensaver.
        s.report(Report {
            id: 1,
            text: "Waiting for display".into(),
            retry: true,
            ..Default::default()
        });
        assert!(s.screensaver_pending);
        s.report(Report {
            screensaver: true,
            text: "Saved result".into(),
            ..Default::default()
        });
        assert_eq!(s.screensaver_notice, "Saved result");
        assert_eq!(s.status, "Waiting for display");
        assert!(s.retry && s.playback == Playback::Idle);
        assert_eq!(s.confirmed_shader, Some(current));
        s.refresh(Arc::new(Listing::default()));
        s.use_as_screensaver();
        assert!(
            rx.try_recv().is_err(),
            "missing Library files cannot be saved"
        );
    }
    #[test]
    fn formatting_is_undoable_and_only_replaces_the_requested_draft() {
        let snapshot: Arc<str> = Arc::from("void f(){}");
        let mut editor = Editor {
            open: true,
            source: TextEdit::new(&*snapshot),
            request: Some(snapshot.clone()),
            ..Editor::default()
        };
        let stale: Arc<str> = Arc::from(&*snapshot);
        assert!(!editor.formatted(stale, Ok("stale".into())));
        assert_eq!(editor.source.text, &*snapshot);
        assert!(editor.formatted(snapshot.clone(), Ok("void f() {}\n".into())));
        assert_eq!(editor.source.text, "void f() {}\n");
        editor.source.undo();
        assert_eq!(editor.source.text, &*snapshot);
        assert!(!editor.formatted(snapshot, Ok("late".into())));
    }

    #[test]
    fn live_edit_error_keeps_last_good_frame_and_late_results_cannot_replace_it() {
        let (control, _rx) = crate::live_preview::Control::channel();
        let mut s = Settings {
            live_preview: Some(control),
            window_open: true,
            ..Settings::default()
        };
        s.editor.begin_new();
        s.sync_live_preview();
        let initial = s.live_generation.clone().unwrap();
        s.refresh(Arc::new(crate::catalog::Listing {
            files: vec!["/first-added.glsl".into()],
            ..Default::default()
        }));
        assert!(Arc::ptr_eq(s.live_generation.as_ref().unwrap(), &initial));
        let frame_len = crate::validator::PREVIEW_WIDTH as usize
            * crate::validator::PREVIEW_HEIGHT as usize
            * 4;
        let pixels = || vec![255; frame_len];
        s.live_frame(initial.clone(), Ok(pixels()));

        s.editor.source = TextEdit::new("void mainImage(");
        s.sync_live_preview();
        let broken = s.live_generation.clone().unwrap();
        s.live_frame(broken.clone(), Err("compile error".into()));
        s.live_frame(initial, Err("stale reply".into()));
        assert_eq!(
            s.preview_notice,
            "compile error Showing the previous frame."
        );
        assert!(s.preview_image.is_some());

        s.editor.source = TextEdit::new("void mainImage(out vec4 c, in vec2 p) { c = vec4(1.0); }");
        s.sync_live_preview();
        s.live_frame(s.live_generation.clone().unwrap(), Ok(pixels()));
        let notice = s.preview_notice.clone();
        s.live_frame(broken, Err("stale compile error".into()));
        assert_eq!(s.preview_notice, notice);
        assert!(notice.starts_with("Live preview"));

        finish(&mut s, &mut Tx::default(), Leave::Library);
        assert!(s.preview_image.is_none());
        assert!(matches!(
            s.live_generation.as_ref().map(|generation| &generation.document),
            Some(Document::Library(path)) if path == &PathBuf::from("/first-added.glsl")
        ));
        assert_eq!(s.draft, Some("/first-added.glsl".into()));
    }

    #[test]
    fn still_preview_uses_latest_new_draft_and_keeps_good_frame_during_rapid_edits() {
        use crate::validator::{PREVIEW_HEIGHT, PREVIEW_WIDTH, Request};
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            validator: Some(tx),
            preview_enabled: true,
            still_only: true,
            window_open: true,
            ..Settings::default()
        };
        s.editor.begin_new();
        s.sync_live_preview();
        let Request::Preview(initial) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert!(initial.matches(&Document::New, Some(TEMPLATE.as_bytes())));
        s.refresh(Arc::new(crate::catalog::Listing {
            files: vec!["/first-added.glsl".into()],
            ..Default::default()
        }));
        assert!(!initial.cancelled());
        s.preview_finished(
            initial,
            Ok(vec![255; (PREVIEW_WIDTH * PREVIEW_HEIGHT * 4) as usize]),
        );

        s.editor.source = TextEdit::new("a");
        s.sync_live_preview();
        let Request::Preview(superseded) = rx.try_recv().unwrap() else {
            panic!()
        };
        s.editor.source = TextEdit::new("ab");
        s.sync_live_preview();
        s.editor.source = TextEdit::new("abc");
        s.sync_live_preview();
        assert!(superseded.cancelled());
        assert!(rx.try_recv().is_err());
        assert!(s.preview_image.is_some());
        s.preview_finished(superseded, Err("superseded error".into()));
        let Request::Preview(latest) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert!(latest.matches(&Document::New, Some(b"abc")));
        s.preview_finished(latest, Err("compile error".into()));
        assert_eq!(
            s.preview_notice,
            "compile error Showing the previous frame."
        );
        assert!(s.preview_image.is_some());
        finish(&mut s, &mut Tx::default(), Leave::Library);
        assert!(s.preview_image.is_none());
    }

    #[test]
    fn live_buffer_is_only_used_for_the_document_being_previewed() {
        let a = PathBuf::from("/A.glsl");
        let b = PathBuf::from("/B.glsl");
        let mut editor = Editor {
            open: true,
            copy_path: Some(Arc::new(a.clone())),
            copy_source: Some(Arc::from("saved")),
            source: TextEdit::new("saved"),
            ..Editor::default()
        };
        assert!(editor.preview_source(Some(&a)).is_none());
        editor.source = TextEdit::new("unsaved");
        assert!(matches!(
            editor.preview_source(Some(&a)),
            Some((Document::Library(path), "unsaved")) if path == a
        ));
        assert!(editor.preview_source(Some(&b)).is_none());
        assert!(editor.preview_source(None).is_none());
        assert_eq!(editor.source.text, "unsaved");

        let mut new = Editor::default();
        new.begin_new();
        assert!(matches!(
            new.preview_source(None),
            Some((Document::New, TEMPLATE))
        ));
        assert!(matches!(
            new.preview_source(Some(&a)),
            Some((Document::New, TEMPLATE))
        ));
    }

    #[test]
    fn filename_is_one_literal_stem_and_invalid_names_write_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("new root");
        for bad in [
            "",
            ".",
            "..",
            "../outside",
            "x/y",
            "/x",
            "x\\y",
            ".hidden",
            "x.glsl",
            "x\n",
            " x",
            "x ",
            "-option",
            &"a".repeat(81),
        ] {
            assert_eq!(
                create(&root, bad, "source").unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        assert!(!root.exists());
        create(&root, "A-1 b_c", "exact\r\nλ").unwrap();
        assert_eq!(
            fs::read(root.join("A-1 b_c.glsl")).unwrap(),
            "exact\r\nλ".as_bytes()
        );
    }
    #[test]
    fn concurrent_publication_has_one_complete_winner_and_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let data = ["1".repeat(65536), "2".repeat(65536)];
        let gate = std::sync::Barrier::new(2);
        let outcomes = std::thread::scope(|scope| {
            data.each_ref()
                .map(|s| {
                    scope.spawn(|| {
                        gate.wait();
                        create(dir.path(), "Race", s)
                    })
                })
                .map(|h| h.join().unwrap())
        });
        assert_eq!(outcomes.iter().filter(|r| r.is_ok()).count(), 1);
        let path = dir.path().join("Race.glsl");
        for (r, bytes) in outcomes.into_iter().zip(data) {
            match r {
                Ok(()) => assert_eq!(fs::read_to_string(&path).unwrap(), bytes),
                Err(e) => assert_eq!(e.kind(), io::ErrorKind::AlreadyExists),
            }
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
