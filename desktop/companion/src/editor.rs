//! A new document is not a wallpaper draft. Only Save touches the library.
use crate::live_preview::Document;
use crate::settings::{Page, Settings, Workspace};
use crate::shader_files::{self, Snapshot};
use rune::tok::{space, type_};
use rune::{El, LiveRegion, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, CodeEditor, ControlSize, Kit, TextInput};
use std::{
    ffi::CString,
    fs,
    io::{self, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::OpenOptionsExt,
    },
    path::{Path, PathBuf},
    sync::Arc,
};

const TEMPLATE: &str = include_str!("new-shader.glsl");
const NAME_HELP: &str = "Use 1–80 characters: A–Z, a–z, digits, spaces, hyphens or underscores. Start with a letter or digit. No trailing space or file extension.";

#[derive(Clone)]
enum Leave {
    Close,
    Quit,
    Select(PathBuf),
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
    #[cfg(test)]
    pub(super) fn source_focused(&self) -> bool {
        self.source.focused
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
    let focus = std::mem::take(&mut s.copy_focus) && s.page == Page::Wallpaper;
    if s.available() != Some(path.as_ref())
        || s.editor.open
        || s.folders.open
        || s.workspace != Workspace::Local
    {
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
                open: focus,
                ..Editor::default()
            };
            if focus && s.window_open {
                tx.focus("shader-source", true);
                tx.scroll_into_view("shader-source");
            }
        }
        Err(error) => {
            s.copy_notice = format!("Cannot open {} for editing: {error}", path.display());
        }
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
pub(crate) fn check_stem(stem: &str) -> io::Result<()> {
    if stem.len() > 80
        || !stem.starts_with(|c: char| c.is_ascii_alphanumeric())
        || stem.ends_with(' ')
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" -_".contains(&b))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, NAME_HELP));
    }
    Ok(())
}
fn create_file(root: &Path, stem: &str, source: &[u8], ext: &str) -> io::Result<()> {
    check_stem(stem)?;
    publish_new(root, &format!("{stem}.{ext}"), source)
}

/// Publish a complete file without replacing any existing directory entry.
fn publish_new(root: &Path, filename: &str, source: &[u8]) -> io::Result<()> {
    let dir = publication_dir(root, filename)?;
    let directory = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    file.write_all(source)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(directory.join(filename))
        .map_err(|e| e.error)?;
    Ok(())
}

/// Stage an import without a directory entry, even if the app exits mid-write.
pub(crate) fn publish_import(
    root: &Path,
    filename: &str,
    source: &[u8],
    before_publish: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let dir = publication_dir(root, filename)?;
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            c".".as_ptr(),
            libc::O_TMPFILE | libc::O_RDWR | libc::O_CLOEXEC,
            0o600 as libc::mode_t,
        )
    };
    if fd < 0 {
        let error = io::Error::last_os_error();
        return Err(
            if matches!(
                error.raw_os_error(),
                Some(libc::EOPNOTSUPP | libc::EINVAL | libc::EISDIR | libc::ENOENT | libc::ENOSYS)
            ) {
                // A named fallback could leave debris on forced Quit. Fail safely
                // rather than stage a name on a filesystem without O_TMPFILE.
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this library filesystem does not support unnamed temporary files; choose a library on a supported filesystem",
                )
            } else {
                error
            },
        );
    }
    // SAFETY: openat returned a new, owned file descriptor.
    let mut file = unsafe { fs::File::from_raw_fd(fd) };
    file.write_all(source)?;
    file.sync_all()?;
    let from = CString::new(format!("/proc/self/fd/{}", file.as_raw_fd())).unwrap();
    let name = CString::new(filename).map_err(|_| io::ErrorKind::InvalidInput)?;
    before_publish()?;
    // Follow the procfs FD link without requiring CAP_DAC_READ_SEARCH.
    // The target is relative to the pinned directory; linkat never replaces it.
    if unsafe {
        libc::linkat(
            libc::AT_FDCWD,
            from.as_ptr(),
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::AT_SYMLINK_FOLLOW,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn publication_dir(root: &Path, filename: &str) -> io::Result<fs::File> {
    if filename.is_empty()
        || filename.starts_with('.')
        || filename.contains(['/', '\\'])
        || filename.chars().any(char::is_control)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a filename, not a path.",
        ));
    }
    // An existing non-directory at the root isn't a shader-name collision.
    fs::create_dir_all(root)
        .map_err(|e| io::Error::other(format!("Cannot open the library folder: {e}")))?;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root)
}

fn show_local(s: &mut Settings) {
    s.switch_page(Page::Wallpaper);
    s.switch_workspace(Workspace::Local);
    s.folders.open = false;
}

fn finish(s: &mut Settings, tx: &mut Tx, target: Leave) {
    let copied = s.editor.copy_source.is_some();
    if copied && s.available() == s.editor.copy_path.as_deref() {
        // Once the copy is closed, don't leave its last frame over the original.
        s.reset_preview();
    }
    s.editor = Editor::default();
    s.sync_live_preview();
    match target {
        Leave::Close => {
            show_local(s);
            s.sync_editor(false);
            tx.focus("Code Editor", true);
        }
        Leave::Quit => tx.quit(),
        Leave::Select(path) => {
            let key = path.to_string_lossy().into_owned();
            show_local(s);
            s.choose_shader(path);
            tx.scroll_into_view(key.clone());
            tx.focus(key, true);
        }
    }
}
fn request_leave(s: &mut Settings, tx: &mut Tx, target: Leave) {
    s.editor.invalidate();
    if s.editor.dirty() {
        // Quit can be requested from any page. Leave it visible until the
        // user chooses Keep editing; local editor actions reveal the editor.
        if !matches!(target, Leave::Quit) {
            show_local(s);
            s.editor.open = true;
        }
        s.editor.leave = Some(target);
        s.sync_live_preview();
        tx.focus("keep-editing", true);
    } else {
        finish(s, tx, target);
    }
}
pub(super) fn toggle(s: &mut Settings, tx: &mut Tx) {
    if s.editor.open {
        request_leave(s, tx, Leave::Close);
    } else if s.copy_focus {
        // The catalog can finish loading the snapshot for the library's Move action,
        // but the reply must not reopen the fold after the user closes it.
        s.copy_focus = false;
    } else {
        s.sync_editor(true);
        if s.editor.open {
            tx.focus("shader-source", true);
            tx.scroll_into_view("shader-source");
        }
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
    if save_new(s) {
        finish(s, tx, Leave::Close);
    }
}

fn save_new(s: &mut Settings) -> bool {
    let stem = &s.editor.name.text;
    match create(&s.library, stem, &s.editor.source.text) {
        Ok(()) => {
            s.saved_shader_notice =
                format!("Saved {stem}.glsl to the library. Wallpaper unchanged.");
            // A first file in a previously empty library is not consent to select it.
            s.preserve_empty_draft = s.draft.is_none();
            true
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
            false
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
    write_existing(s);
}

fn write_existing(s: &mut Settings) -> bool {
    let Some((root, path, snapshot)) = mutation_target(s) else {
        s.editor.notice =
            "The original is unavailable for editing. You can still save a copy.".into();
        return false;
    };
    if s.editor.copy_source.as_deref() == Some(s.editor.source.text.as_str()) {
        s.editor.notice =
            "No source changes to save in place. Use Save a copy to write the new file name."
                .into();
        return false;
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
            true
        }
        Err(e) => {
            s.editor.notice =
                format!("Could not save: {e} Your draft is still open. To keep it, save a copy.");
            false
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
        Err(e) => s.copy_notice = format!("Could not move the shader: {e}"),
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
pub(super) fn banner(s: &Settings, k: &Kit) -> Option<El> {
    let body = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_base);
    let surface = crate::settings::banner_surface(k);
    if s.editor.confirm_move && can_move(s) {
        let (root, path, _) = mutation_target(s).expect("same selected shader");
        return Some(surface.key("move-shader-banner").child(body(&format!(
            "Move {} into {}? You can move it back in the file browser. This won’t change the running wallpaper.",
            path.display(), root.join(".deleted").display(),
        ))).child(row().gap(space::S2).flex_wrap()
            .child(action(k, "Cancel", "cancel-move-shader", true, |s, tx| {
                s.editor.confirm_move = false;
                tx.focus("Move to .deleted", true);
                tx.scroll_into_view("Move to .deleted");
            }))
            .child(action(k, "Move shader", "confirm-move-shader", false, move_shader))));
    }
    let target = s.editor.leave.as_ref().filter(|_| s.editor.dirty())?;
    let named = !s.editor.name.text.is_empty();
    let can_save = named || mutation_target(s).is_some();
    let (save, discard) = match (target, named && s.editor.is_copy()) {
        (Leave::Close, true) => ("Save copy & close", "Discard & close"),
        (Leave::Close, false) => ("Save & close", "Discard & close"),
        (Leave::Quit, true) => ("Save copy & quit", "Discard & quit"),
        (Leave::Quit, false) => ("Save & quit", "Discard & quit"),
        (Leave::Select(_), true) => ("Save copy & switch", "Discard & switch"),
        (Leave::Select(_), false) => ("Save & switch", "Discard & switch"),
    };
    Some(
        surface
            .key("unsaved-edits-banner")
            .child(body("You have unsaved shader edits.").live_region(LiveRegion::Polite))
            .children((!s.editor.notice.is_empty()).then(|| {
                body(&s.editor.notice)
                    .key("leave-notice")
                    .live_region(LiveRegion::Polite)
            }))
            .child(
                row()
                    .gap(space::S2)
                    .flex_wrap()
                    .children(can_save.then(|| {
                        action(k, save, "save-and-leave", true, |s, tx| {
                            let Some(target) = s.editor.leave.clone() else {
                                return;
                            };
                            let saved = if s.editor.name.text.is_empty() {
                                write_existing(s)
                            } else {
                                save_new(s)
                            };
                            if saved {
                                finish(s, tx, target);
                            }
                        })
                    }))
                    .child(action(k, discard, "discard", false, |s, tx| {
                        if let Some(target) = s.editor.leave.take() {
                            finish(s, tx, target);
                        }
                    }))
                    .child(action(k, "Keep editing", "keep-editing", false, |s, tx| {
                        s.editor.leave = None;
                        show_local(s);
                        s.editor.open = true;
                        s.sync_live_preview();
                        tx.focus("shader-source", true);
                        tx.scroll_into_view("shader-source");
                    })),
            ),
    )
}

pub fn view(s: &Settings, k: &Kit, source_height: f32) -> El {
    let copying = s.editor.copy_source.is_some();
    let editable = mutation_target(s).is_some();
    let body = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_base);
    col().key("library-editor").w_full().py(space::S2).gap(space::S2).child(
        text(if copying { "Selected shader source" } else { "New Shader" })
            .role("heading").font(type_::TITLE).color(k.c.text_base),
    )
            .child(
                TextInput::new(&s.editor.name)
                    .label("File name")
                    .description(NAME_HELP)
                    .placeholder("File name without .glsl")
                    .on_edit(|s: &mut Settings| &mut s.editor.name)
                    .on_change(|s: &mut Settings, _| {
                        s.editor.notice.clear();
                        s.sync_editor_tray();
                    })
                    .on_focus_change(|_: &mut Settings, focused, tx| {
                        if focused {
                            reveal(tx, "shader-name");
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
                            reveal(tx, "shader-source");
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
                        "Close editor",
                        "editor-back",
                        false,
                        |s, tx| request_leave(s, tx, Leave::Close),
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
            )
}

fn reveal(tx: &mut Tx, key: &'static str) {
    // The code field has its own scroll surface. Reveal the field in the
    // surrounding pane rather than scrolling the field's contents.
    tx.scroll_into_view_in("details-scroll", key);
    tx.scroll_into_view_in("compact-scroll", key);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn switch_fixture(root: &Path) -> (Settings, PathBuf, PathBuf) {
        let a = root.join("A.glsl");
        let b = root.join("B.glsl");
        fs::write(&a, "original A").unwrap();
        fs::write(&b, "original B").unwrap();
        let mut s = Settings {
            library: root.into(),
            window_open: true,
            ..Default::default()
        };
        s.refresh(Arc::new(crate::catalog::Listing {
            files: vec![a.clone(), b.clone()],
            ..Default::default()
        }));
        (s, a, b)
    }

    fn click(rt: &mut rune::Runtime<Settings>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
    }

    #[test]
    fn tray_scene_menu_updates_on_edit_undo_save_and_discard() {
        let root = tempfile::tempdir().unwrap();
        let (mut s, a, _) = switch_fixture(root.path());
        s.generation = 1;
        s.quiet = crate::controller::Quiet::Off;
        s.scenes
            .insert("Example", crate::scenes::tests::shader().into(), |_| Ok(()))
            .unwrap();
        let scene = crate::tray::scene_items(&s).next().unwrap();
        s.tray_menu_observer = Some(Default::default());
        s.refresh_tray();
        let request = Arc::new(a.clone());
        s.copy_request = Some(request.clone());
        s.copy_focus = true;
        open_copy(
            &mut s,
            &mut Tx::default(),
            request,
            shader_files::read(root.path(), &a),
        );
        let mut rt = rune::Runtime::new(
            s,
            crate::settings::view,
            (1150., 900.),
            rune::Env::new(true, 1.),
        );
        let assert_scene = |s: &Settings, step, enabled: bool| {
            assert_eq!(s.editor.dirty(), !enabled, "{step}: editor dirtiness");
            assert!(
                s.tray_menu_observer
                    .as_ref()
                    .unwrap()
                    .borrow()
                    .contains(&scene.clone().enabled(enabled)),
                "{step}: stale tray Scene item (expected enabled={enabled})"
            );
        };
        let focus = |rt: &mut rune::Runtime<Settings>, key| {
            rt.update(|_, tx| {
                tx.focus(key, true);
                reveal(tx, key);
            });
            rt.frame(0.);
        };
        let undo = |rt: &mut rune::Runtime<Settings>| {
            rt.key(rune::KeyEvent {
                key: rune::Key::Command('z'),
                mods: rune::Mods {
                    cmd: true,
                    ctrl: true,
                    ..Default::default()
                },
            });
        };
        focus(&mut rt, "shader-source");
        assert_scene(&rt.state, "open", true);
        rt.paste("edited ");
        rt.frame(0.);
        assert_scene(&rt.state, "edit", false);
        undo(&mut rt);
        rt.frame(0.);
        assert_scene(&rt.state, "undo", true);
        rt.paste("saved ");
        rt.frame(0.);
        assert_scene(&rt.state, "edit again", false);
        rt.update(|_, tx| tx.scroll_into_view_in("details-scroll", "save-shader"));
        rt.frame(0.);
        click(&mut rt, "save-shader");
        assert_scene(&rt.state, "save", true);
        let saved = fs::read_to_string(&a).unwrap();
        assert!(saved.contains("saved "));

        focus(&mut rt, "shader-name");
        rt.paste("Discarded copy");
        rt.frame(0.);
        assert_scene(&rt.state, "rename draft", false);
        click(&mut rt, "Code Editor");
        click(&mut rt, "discard");
        assert_scene(&rt.state, "discard", true);
        assert_eq!(fs::read_to_string(&a).unwrap(), saved);
        assert!(!root.path().join("Discarded copy.glsl").exists());
    }

    #[test]
    fn keep_editing_from_quit_returns_to_the_focused_editor_on_wallpaper() {
        for page in ["App Settings", "Experimental"] {
            let mut s = Settings {
                window_open: true,
                ..Default::default()
            };
            s.editor.begin_new();
            s.editor.source = TextEdit::new("unsaved edits");
            let mut rt = rune::Runtime::new(
                s,
                crate::settings::view,
                (900., 800.),
                rune::Env::new(true, 1.),
            );
            rt.frame(0.);
            click(&mut rt, &format!("page:{page}"));
            assert_ne!(rt.state.page, Page::Wallpaper);
            assert!(rt.find("shader-source").is_none());
            click(&mut rt, "Quit Papertoy Desktop");
            assert_ne!(rt.state.page, Page::Wallpaper);
            assert!(matches!(rt.state.editor.leave, Some(Leave::Quit)));
            click(&mut rt, "keep-editing");
            assert_eq!(rt.state.page, Page::Wallpaper);
            assert_eq!(rt.state.workspace, Workspace::Local);
            assert!(rt.state.editor.leave.is_none());
            assert!(rt.find("shader-source").is_some());
            assert_eq!(rt.state.editor.source.text, "unsaved edits");
            rt.paste("still editing");
            rt.frame(0.);
            assert!(rt.state.editor.source.text.contains("still editing"));
        }
    }

    #[test]
    fn save_and_switch_from_top_banner_writes_before_switching() {
        let root = tempfile::tempdir().unwrap();
        let (mut s, a, b) = switch_fixture(root.path());
        let request = Arc::new(a.clone());
        s.copy_request = Some(request.clone());
        s.copy_focus = true;
        open_copy(
            &mut s,
            &mut Tx::default(),
            request,
            shader_files::read(root.path(), &a),
        );
        s.editor.source = TextEdit::new("edited A");
        let mut rt = rune::Runtime::new(
            s,
            crate::settings::view,
            (900., 650.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        click(&mut rt, b.to_str().unwrap());
        assert_eq!(rt.state.draft.as_ref(), Some(&a));
        let (_, banner_y) = rt.find("unsaved-edits-banner").unwrap();
        assert!(banner_y < rt.find("shader-preview").unwrap().1);
        for label in ["Save & switch", "Discard & switch", "Keep editing"] {
            assert!(
                rt.accessibility_tree()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(label)),
                "missing {label}"
            );
        }
        rt.update(|s, _| s.switch_workspace(Workspace::Shadertoy));
        rt.frame(0.);
        assert_eq!(rt.state.workspace, Workspace::Shadertoy);
        click(&mut rt, "keep-editing");
        assert_eq!(rt.state.workspace, Workspace::Local);
        assert!(rt.state.editor.open && rt.state.editor.dirty());
        rt.paste("kept editing");
        rt.frame(0.);
        let edited = rt.state.editor.source.text.clone();
        assert!(edited.contains("kept editing"), "source must have focus");
        click(&mut rt, b.to_str().unwrap());
        click(&mut rt, "save-and-leave");
        assert_eq!(fs::read_to_string(&a).unwrap(), edited);
        assert_eq!(fs::read_to_string(&b).unwrap(), "original B");
        assert_eq!(rt.state.draft, Some(b));
        assert!(!rt.state.editor.open && !rt.state.editor.dirty());
        assert!(rt.find("unsaved-edits-banner").is_none());
    }

    #[test]
    fn save_named_copy_and_switch_preserves_read_only_and_writable_originals() {
        use std::os::unix::fs::PermissionsExt;

        for mode in [0o444, 0o644] {
            let root = tempfile::tempdir().unwrap();
            let (mut s, a, b) = switch_fixture(root.path());
            fs::set_permissions(&a, fs::Permissions::from_mode(mode)).unwrap();
            let request = Arc::new(a.clone());
            s.copy_request = Some(request.clone());
            s.copy_focus = true;
            open_copy(
                &mut s,
                &mut Tx::default(),
                request,
                shader_files::read(root.path(), &a),
            );
            assert_eq!(mutation_target(&s).is_some(), mode == 0o644);
            s.editor.source = TextEdit::new("personal edits");
            s.editor.name = TextEdit::new("B");
            let mut rt = rune::Runtime::new(
                s,
                crate::settings::view,
                (900., 650.),
                rune::Env::new(true, 1.),
            );
            rt.frame(0.);
            click(&mut rt, b.to_str().unwrap());
            assert!(
                rt.accessibility_tree()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some("Save copy & switch"))
            );
            click(&mut rt, "save-and-leave");
            assert_eq!(rt.state.draft.as_ref(), Some(&a));
            assert_eq!(rt.state.editor.source.text, "personal edits");
            assert_eq!(rt.state.editor.name.text, "B");
            assert!(rt.state.editor.open && rt.state.editor.leave.is_some());
            assert!(rt.state.editor.notice.contains("already exists"));
            assert!(rt.find("leave-notice").is_some());
            assert_eq!(fs::read_to_string(&b).unwrap(), "original B");
            rt.state.editor.name = TextEdit::new("Personal");
            click(&mut rt, "save-and-leave");
            assert_eq!(rt.state.draft, Some(b));
            assert!(rt.find("unsaved-edits-banner").is_none());
            assert_eq!(fs::read_to_string(&a).unwrap(), "original A");
            assert_eq!(
                fs::read_to_string(root.path().join("Personal.glsl")).unwrap(),
                "personal edits"
            );
        }
    }

    #[test]
    fn save_and_leave_collision_keeps_new_draft_and_banner_until_retried() {
        let root = tempfile::tempdir().unwrap();
        let (s, a, b) = switch_fixture(root.path());
        let mut rt = rune::Runtime::new(
            s,
            crate::settings::view,
            (900., 650.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        click(&mut rt, "New Shader");
        assert!(rt.state.editor.open);
        rt.paste("A");
        rt.frame(0.);
        assert_eq!(rt.state.editor.name.text, "A", "file name must have focus");
        click(&mut rt, b.to_str().unwrap());
        click(&mut rt, "save-and-leave");
        assert_eq!(rt.state.draft.as_ref(), Some(&a));
        assert_eq!(fs::read_to_string(&a).unwrap(), "original A");
        assert!(rt.state.editor.open && rt.state.editor.dirty());
        assert!(rt.state.editor.notice.contains("already exists"));
        assert!(rt.find("leave-notice").is_some());
        rt.state.editor.name = TextEdit::new("Unique");
        click(&mut rt, "save-and-leave");
        assert_eq!(
            fs::read_to_string(root.path().join("Unique.glsl")).unwrap(),
            TEMPLATE
        );
        assert_eq!(rt.state.draft, Some(b));
        assert!(rt.find("unsaved-edits-banner").is_none());
    }

    #[test]
    fn move_can_be_confirmed_or_cancelled_with_editor_collapsed() {
        let root = tempfile::tempdir().unwrap();
        let (mut s, a, _) = switch_fixture(root.path());
        let request = Arc::new(a.clone());
        s.copy_request = Some(request.clone());
        open_copy(
            &mut s,
            &mut Tx::default(),
            request,
            shader_files::read(root.path(), &a),
        );
        assert!(can_move(&s) && !s.editor.open);
        let mut rt = rune::Runtime::new(
            s,
            crate::settings::view,
            (900., 650.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        click(&mut rt, "Move to .deleted");
        assert!(rt.find("move-shader-banner").is_some());
        assert!(rt.find("shader-source").is_none());
        click(&mut rt, "cancel-move-shader");
        assert!(a.exists());
        assert!(rt.find("move-shader-banner").is_none());
        click(&mut rt, "Move to .deleted");
        click(&mut rt, "confirm-move-shader");
        assert!(!a.exists());
        assert_eq!(
            fs::read_to_string(root.path().join(".deleted/A.glsl")).unwrap(),
            "original A"
        );
        assert!(rt.find("move-shader-banner").is_none());
    }

    #[test]
    fn workspace_switch_preserves_local_draft_dirty_text_and_diagnostics() {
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
        for workspace in [
            Workspace::Community,
            Workspace::Shadertoy,
            Workspace::Community,
            Workspace::Local,
            Workspace::Import,
            Workspace::Local,
        ] {
            s.switch_workspace(workspace);
            assert!(s.import_apply_blocked().unwrap().contains("edits"));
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
        let path = dir.join("Tidelines.glsl");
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
        s.copy_focus = true;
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
        s.live_frame(
            initial.clone(),
            Ok(crate::live_preview::Frame {
                pixels: pixels(),
                meter: None,
            }),
        );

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
        s.live_frame(
            s.live_generation.clone().unwrap(),
            Ok(crate::live_preview::Frame {
                pixels: pixels(),
                meter: None,
            }),
        );
        let notice = s.preview_notice.clone();
        s.live_frame(broken, Err("stale compile error".into()));
        assert_eq!(s.preview_notice, notice);
        assert!(notice.starts_with("Live preview"));

        finish(&mut s, &mut Tx::default(), Leave::Close);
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
        finish(&mut s, &mut Tx::default(), Leave::Close);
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
