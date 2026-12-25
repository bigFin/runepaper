// SPDX-License-Identifier: GPL-3.0-only
//! Local-only import. The validator checks exactly the bytes we publish.
use crate::{
    Settings,
    bundle::{self, Binding},
    editor,
    settings::{Page, Workspace},
    validator, wire,
};
use rune::{El, FileDialogOptions, LiveRegion, TextEdit, Tx, col, row, text, tok::space};
use rune_kit::{Button, ButtonVariant, CodeEditor, Kit, TextInput};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

const ACTION: &str = "Import GLSL / Shadertoy";
const SHADERTOY_URL: &str = "https://www.shadertoy.com";

#[derive(Default)]
pub struct Panel {
    name: TextEdit,
    paste: TextEdit,
    file: Option<PathBuf>,
    dropped_bytes: Option<Arc<[u8]>>,
    notice: String,
    browser_notice: String,
    browser_request: Option<Arc<()>>,
    pending: Option<Arc<Job>>,
    graph: Option<GraphEdit>,
}

const TABS: [&str; 6] = [
    "Image", "Common", "Buffer A", "Buffer B", "Buffer C", "Buffer D",
];

#[derive(Default)]
struct GraphEdit {
    tab: usize,
    common: TextEdit,
    buffers: [TextEdit; 4],
    bindings: [[Binding; 4]; 5],
}

impl Panel {
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }
    pub fn cancel(&mut self) {
        if let Some(job) = self.pending.take() {
            job.cancelled.store(true, Ordering::Release);
            self.notice = "Import canceled. A save already committed stays in the library.".into();
        }
    }
    pub fn leave(&mut self) {
        self.cancel();
        *self = Self::default();
    }
    fn edited(&mut self) {
        self.cancel();
        self.notice.clear();
    }
}

enum Source {
    Paste(Arc<[u8]>),
    File(PathBuf),
    Graph {
        image: Box<Source>,
        common: String,
        buffers: [String; 4],
        bindings: [[Binding; 4]; 5],
    },
}

pub struct Job {
    root: PathBuf,
    filename: String,
    source: Source,
    cancelled: AtomicBool,
}

/// The UI may forget a canceled job, but its request owns this ticket until
/// it has stopped touching the filesystem (or is discarded without running).
#[derive(Default)]
pub(crate) struct Activity(Arc<AtomicUsize>);

impl Activity {
    pub(crate) fn busy(&self) -> bool {
        self.0.load(Ordering::Acquire) != 0
    }

    fn track(&self, job: Arc<Job>) -> Work {
        self.0.fetch_add(1, Ordering::Relaxed);
        Work {
            job,
            _ticket: Ticket(self.0.clone()),
        }
    }
}

struct Ticket(Arc<AtomicUsize>);
impl Drop for Ticket {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

pub(crate) struct Work {
    job: Arc<Job>,
    _ticket: Ticket,
}

impl Work {
    pub(crate) fn run(self, helper: Option<&Path>) -> (Arc<Job>, Result<PathBuf, String>) {
        let result = helper
            .ok_or_else(|| "Validation needs the packaged sandbox.".to_owned())
            .and_then(|helper| self.job.run(helper));
        (self.job, result)
    }
}

fn filename(name: &str) -> Result<String, String> {
    const HELP: &str = "Enter a shader name (1–80 characters): use letters, numbers, spaces, hyphens or underscores, without an extension.";
    if name.chars().any(char::is_control) {
        return Err(HELP.into());
    }
    let slug = name
        .trim_matches(' ')
        .replace(' ', "-")
        .to_ascii_lowercase();
    if slug.is_empty()
        || slug.len() > 80
        || !slug
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_".contains(&c))
    {
        return Err(HELP.into());
    }
    Ok(format!("{slug}.glsl"))
}

fn visible(s: &Settings) -> bool {
    s.page == Page::Wallpaper && s.workspace == Workspace::LocalGlsl && s.window_open
}

impl Job {
    fn check(
        &self,
        validate: impl FnOnce(&[u8]) -> Result<(), String>,
    ) -> Result<Arc<[u8]>, String> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err("Import canceled.".into());
        }
        let bytes = match &self.source {
            Source::Graph {
                image,
                common,
                buffers,
                bindings,
            } => {
                let image = image.plain()?;
                let image = std::str::from_utf8(&image).expect("plain GLSL is UTF-8");
                Arc::from(
                    bundle::studio(
                        image,
                        common,
                        buffers.each_ref().map(String::as_str),
                        *bindings,
                    )
                    .map_err(|e| e.to_string())?,
                )
            }
            source => source.plain()?,
        };
        validate(&bytes)?;
        Ok(bytes)
    }

    pub fn run(&self, helper: &Path) -> Result<PathBuf, String> {
        let bytes =
            self.check(|bytes| validator::validate_import(helper, bytes, &self.cancelled))?;
        self.publish(&bytes, || ())
    }

    fn publish(&self, bytes: &[u8], staged: impl FnOnce()) -> Result<PathBuf, String> {
        let current = || {
            if self.cancelled.load(Ordering::Acquire) {
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Import canceled",
                ))
            } else {
                Ok(())
            }
        };
        current().map_err(|error| error.to_string())?;
        editor::publish_import(&self.root, &self.filename, bytes, || {
            staged();
            current()
        })
        .map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => format!(
                "{} already exists. Choose another shader name; nothing was overwritten.",
                self.filename
            ),
            io::ErrorKind::Interrupted => "Import canceled.".into(),
            _ => format!("Cannot save {}: {error}", self.filename),
        })?;
        Ok(self.root.join(&self.filename))
    }
}

impl Source {
    fn plain(&self) -> Result<Arc<[u8]>, String> {
        let bytes = match self {
            Self::Paste(source) => source.clone(),
            Self::File(path) => {
                if !path.is_absolute()
                    || !path.extension().is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("glsl") || ext.eq_ignore_ascii_case("frag")
                    })
                {
                    return Err("Choose a local .glsl or .frag file.".into());
                }
                Arc::from(
                    wire::read_library_source(path)
                        .map_err(|e| format!("Cannot read {}: {e}", path.display()))?,
                )
            }
            Self::Graph { .. } => unreachable!("Image is plain GLSL"),
        };
        let source = std::str::from_utf8(&bytes).map_err(|_| "Expected UTF-8 GLSL text.")?;
        if bytes.len() > validator::MAX_SOURCE
            || source.trim().is_empty()
            || source.contains('\0')
            || crate::bundle::is_bundle(&bytes)
        {
            return Err(
                "Expected nonempty plain GLSL text, at most 1 MiB and without NUL bytes.".into(),
            );
        }
        Ok(bytes)
    }
}

pub fn open(s: &mut Settings, tx: &mut Tx) {
    s.switch_workspace(Workspace::LocalGlsl);
    tx.focus("import-glsl-name", true);
}

pub fn dropped(s: &mut Settings, tx: &mut Tx, path: PathBuf, bytes: Vec<u8>) {
    open(s, tx);
    let p = &mut s.glsl_import;
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        p.name = TextEdit::new(stem);
    }
    p.dropped_bytes = Some(Arc::from(bytes));
    p.file = Some(path);
}

fn close(s: &mut Settings, tx: &mut Tx) {
    s.switch_workspace(Workspace::Local);
    tx.focus(ACTION, true);
}

fn submit(s: &mut Settings) {
    if !visible(s) || s.glsl_import.pending() {
        return;
    }
    let p = &mut s.glsl_import;
    let mut filename = match filename(&p.name.text) {
        Ok(name) => name,
        Err(error) => {
            p.notice = error;
            return;
        }
    };
    let mut source = if let Some(bytes) = &p.dropped_bytes {
        Source::Paste(bytes.clone())
    } else if let Some(path) = &p.file {
        Source::File(path.clone())
    } else {
        if p.paste.text.len() > validator::MAX_SOURCE {
            p.notice = "GLSL source exceeds 1 MiB.".into();
            return;
        }
        Source::Paste(Arc::from(p.paste.text.as_bytes()))
    };
    if let Some(graph) = &p.graph {
        let size =
            graph.common.text.len() + graph.buffers.iter().map(|b| b.text.len()).sum::<usize>();
        if size > validator::MAX_SOURCE {
            p.notice = "Combined GLSL exceeds 1 MiB.".into();
            return;
        }
        filename.truncate(filename.len() - "glsl".len());
        filename.push_str("ptbundle");
        source = Source::Graph {
            image: Box::new(source),
            common: graph.common.text.clone(),
            buffers: graph.buffers.each_ref().map(|b| b.text.clone()),
            bindings: graph.bindings,
        };
    }
    let job = Arc::new(Job {
        root: s.library.clone(),
        filename,
        source,
        cancelled: AtomicBool::new(false),
    });
    if s.validator.as_ref().is_some_and(|tx| {
        tx.try_send(validator::Request::LocalGlsl(
            s.glsl_import_activity.track(job.clone()),
        ))
        .is_ok()
    }) {
        p.pending = Some(job);
        p.notice = if p.graph.is_some() {
            "Validating Shadertoy passes…"
        } else {
            "Validating GLSL…"
        }
        .into();
    } else {
        p.notice = "Validator unavailable or busy. Try again shortly.".into();
    }
}

pub fn finish(s: &mut Settings, tx: &mut Tx, job: Arc<Job>, result: Result<PathBuf, String>) {
    if !visible(s)
        || !s
            .glsl_import
            .pending
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &job))
    {
        return;
    }
    s.glsl_import.pending = None;
    match result {
        Ok(path) => {
            let key = path.to_string_lossy().into_owned();
            s.select_imported_shader(path);
            tx.scroll_into_view(key.clone());
            tx.focus(key, true);
        }
        Err(error) => {
            s.glsl_import.notice = error;
            tx.scroll_into_view("import-glsl-diagnostic");
        }
    }
}

fn browse(s: &mut Settings, tx: &mut Tx) {
    tx.open_file(
        FileDialogOptions {
            title: "Import local GLSL".into(),
            directory: Some(s.library.clone()),
            ..Default::default()
        }
        .filter("GLSL shaders", &["glsl", "frag", "GLSL", "FRAG"]),
        |s: &mut Settings, result, _| {
            if !visible(s) {
                return;
            }
            let p = &mut s.glsl_import;
            match result {
                Ok(Some(path)) => {
                    p.edited();
                    if p.name.text.is_empty()
                        && let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
                    {
                        p.name = TextEdit::new(stem);
                    }
                    p.file = Some(path);
                    p.dropped_bytes = None;
                }
                Ok(None) => (),
                Err(_) => {
                    p.notice = "File chooser unavailable. You can still paste GLSL below.".into()
                }
            }
        },
    );
}

fn open_shadertoy(s: &mut Settings) {
    let p = &mut s.glsl_import;
    if p.browser_request.is_some() {
        return;
    }
    let Some(ui) = s.folders.opener_handle() else {
        p.browser_notice = "The desktop opener is not ready. Try again.".into();
        return;
    };
    let request = Arc::new(());
    let pending = request.clone();
    // No HTTP client: send only the fixed URL to the packaged desktop opener.
    match crate::file_browser::open_uri(SHADERTOY_URL, move |notice| {
        ui.update(move |s, _| {
            let p = &mut s.glsl_import;
            if p.browser_request
                .as_ref()
                .is_some_and(|r| Arc::ptr_eq(r, &pending))
            {
                p.browser_request = None;
                p.browser_notice = notice;
            }
        });
    }) {
        Ok(()) => {
            p.browser_request = Some(request);
            p.browser_notice.clear();
        }
        Err(error) => p.browser_notice = format!("Could not start the desktop opener: {error}"),
    }
}

pub fn view(s: &Settings, k: &Kit) -> El {
    let p = &s.glsl_import;
    let label = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_base);
    col().gap(space::S2).w_full()
        .child(text(ACTION).role("heading").font(k.ty.body_medium).color(k.c.text_base))
        .child(label("Paste a standalone GLSL shader (for example, a Shadertoy Image pass) or choose a local file. Saving does not change the wallpaper."))
        .child(label("Shader name"))
        .child(TextInput::new(&p.name).label("Shader name").placeholder("Name without extension")
            .on_edit(|s: &mut Settings| &mut s.glsl_import.name).on_change(|s: &mut Settings, _| s.glsl_import.edited())
            .build(k).key("import-glsl-name"))
        .child(row().gap(space::S2).flex_wrap()
            .child(Button::new("Import .glsl / .frag file…").on_press_tx(browse).build(k).key("import-glsl-file").press_on_return())
            .child(Button::new("Open Shadertoy").disabled(p.browser_request.is_some()).on_press(open_shadertoy).build(k).key("import-glsl-open-shadertoy").press_on_return()))
        .children(p.file.as_ref().map(|path| label(&format!("Selected file: {}. Editing the paste box switches back to pasted text.", path.display()))))
        .child(Button::new(if p.graph.is_some() { "Remove extra passes and bindings" } else { "Add Shadertoy passes and channels" })
            .disabled(p.pending()).on_press(|s: &mut Settings| {
                s.glsl_import.edited();
                s.glsl_import.graph = if s.glsl_import.graph.is_some() { None } else { Some(GraphEdit::default()) };
            }).build(k).key("shader-graph-toggle").press_on_return())
        .child(p.graph.as_ref().map_or_else(|| image_edit(p, k), |graph| graph_edit(p, graph, k)))
        .child(row().gap(space::S2).flex_wrap()
            .child(Button::new(if p.graph.is_some() { "Validate & Save Bundle" } else { "Validate & Save GLSL" }).variant(ButtonVariant::Contrast).disabled(p.pending()).on_press(submit).build(k).key("import-glsl-save").press_on_return())
            .child(Button::new("Cancel").on_press_tx(close).build(k).key("import-glsl-cancel").press_on_return()))
        .children((!p.notice.is_empty()).then(|| label(&p.notice).key("import-glsl-diagnostic").live_region(LiveRegion::Polite)))
        .children((!p.browser_notice.is_empty()).then(|| label(&p.browser_notice).live_region(LiveRegion::Polite)))
}

fn image_edit(p: &Panel, k: &Kit) -> El {
    col()
        .gap(space::S1)
        .child(text("Paste GLSL").font(k.ty.ui).color(k.c.text_base))
        .child(
            CodeEditor::new(&p.paste)
                .language("glsl")
                .height(205.)
                .scroll_bar(true)
                .indent_with_tab(false)
                .label("Paste GLSL")
                .on_edit(|s: &mut Settings| &mut s.glsl_import.paste)
                .on_change(|s: &mut Settings, _| {
                    s.glsl_import.edited();
                    s.glsl_import.file = None;
                    s.glsl_import.dropped_bytes = None;
                })
                .build(k)
                .key("import-glsl-paste"),
        )
}

fn graph_edit(p: &Panel, graph: &GraphEdit, k: &Kit) -> El {
    let tab = graph.tab;
    let mut tabs = row().gap(space::S1).flex_wrap().label("GLSL passes");
    for (i, label) in TABS.into_iter().enumerate() {
        tabs = tabs.child(
            Button::new(label)
                .pressed(tab == i)
                .on_press(move |s: &mut Settings| {
                    if let Some(g) = &mut s.glsl_import.graph {
                        g.tab = i;
                    }
                })
                .build(k)
                .key(format!("shader-pass-{i}"))
                .press_on_return(),
        );
    }
    let mut result = col().gap(space::S2)
        .child(text("Image is required. Common and Buffers A through D are optional. Bind channels per pass. A buffer may read its own previous frame. External textures are not imported.").wrap().font(k.ty.ui).color(k.c.text_base))
        .child(tabs);
    let pass = if tab == 0 {
        image_edit(p, k)
    } else {
        let source = if tab == 1 {
            &graph.common
        } else {
            &graph.buffers[tab - 2]
        };
        CodeEditor::new(source)
            .language("glsl")
            .height(205.)
            .scroll_bar(true)
            .indent_with_tab(false)
            .label(TABS[tab])
            .on_edit(move |s: &mut Settings| {
                let g = s.glsl_import.graph.as_mut().expect("open graph");
                if tab == 1 {
                    &mut g.common
                } else {
                    &mut g.buffers[tab - 2]
                }
            })
            .on_change(|s: &mut Settings, _| s.glsl_import.edited())
            .build(k)
            .key(format!("shader-pass-editor-{tab}"))
    };
    result = result.child(pass);
    if tab != 1 {
        let index = if tab == 0 { 0 } else { tab - 1 };
        for slot in 0..4 {
            let mut options = row()
                .gap(space::S1)
                .flex_wrap()
                .label(format!("iChannel{slot}"));
            for (binding, title) in Binding::OPTIONS.into_iter().zip(Binding::LABELS) {
                options = options.child(
                    Button::new(title)
                        .pressed(graph.bindings[index][slot] == binding)
                        .on_press(move |s: &mut Settings| {
                            s.glsl_import.edited();
                            if let Some(g) = &mut s.glsl_import.graph {
                                g.bindings[index][slot] = binding;
                            }
                        })
                        .build(k)
                        .key(format!("shader-channel-{slot}-{title}"))
                        .press_on_return(),
                );
            }
            result = result
                .child(
                    text(format!("iChannel{slot}"))
                        .font(k.ty.ui)
                        .color(k.c.text_base),
                )
                .child(options);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        sync::mpsc::sync_channel,
    };

    const GLSL: &str = "void mainImage(out vec4 c, in vec2 p) { c = vec4(1.); }\n";

    #[test]
    fn slug_normalizes_names_and_rejects_paths_extensions_and_controls() {
        assert_eq!(filename(" Spiral GLOW_2 ").unwrap(), "spiral-glow_2.glsl");
        assert_eq!(filename("_safe").unwrap(), "_safe.glsl");
        for bad in [
            "",
            "   ",
            "..",
            "a..b",
            ".hidden",
            "a.glsl",
            "../outside",
            "/absolute",
            "x\\y",
            "a\n",
            "a\t",
            "a\0",
            "雪",
            &"x".repeat(81),
        ] {
            assert!(filename(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn local_source_refuses_symlinks_and_invalid_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("input.FRAG");
        let symlinked = dir.path().join("link.glsl");
        fs::write(&real, GLSL).unwrap();
        symlink(&real, &symlinked).unwrap();
        let job = |path| Job {
            root: dir.path().into(),
            filename: "saved.glsl".into(),
            source: Source::File(path),
            cancelled: Default::default(),
        };
        assert!(
            job(symlinked)
                .check(|_| panic!("symlink passed"))
                .unwrap_err()
                .contains("Cannot read")
        );
        assert_eq!(
            &*job(real.clone()).check(|_| Ok(())).unwrap(),
            GLSL.as_bytes()
        );
        for data in [b"\0".as_slice(), b"\xff", b"\n", b"PTBND001 pretend"] {
            fs::write(&real, data).unwrap();
            assert!(
                job(real.clone())
                    .check(|_| panic!("invalid data passed"))
                    .is_err()
            );
        }
    }

    #[test]
    fn atomic_publish_never_replaces_entries_or_follows_the_library_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        fs::create_dir(&root).unwrap();
        let outside = dir.path().join("outside");
        fs::write(&outside, b"original").unwrap();
        symlink(&outside, root.join("link.glsl")).unwrap();
        fs::create_dir(root.join("directory.glsl")).unwrap();
        fs::write(root.join("already.glsl"), b"original").unwrap();
        for name in [
            "link.glsl",
            "directory.glsl",
            "already.glsl",
            "../outside",
            "/evil",
            "a\\b",
        ] {
            assert!(
                editor::publish_import(&root, name, GLSL.as_bytes(), || Ok(())).is_err(),
                "replaced {name}"
            );
        }
        let linked_root = dir.path().join("linked-root");
        symlink(&root, &linked_root).unwrap();
        assert!(
            editor::publish_import(&linked_root, "new.glsl", GLSL.as_bytes(), || Ok(())).is_err()
        );
        assert!(!root.join("new.glsl").exists());
        editor::publish_import(&root, "new.glsl", GLSL.as_bytes(), || Ok(())).unwrap();
        assert_eq!(fs::read(root.join("new.glsl")).unwrap(), GLSL.as_bytes());
        assert_eq!(fs::read(root.join("already.glsl")).unwrap(), b"original");
        assert_eq!(fs::read(outside).unwrap(), b"original");
        assert!(root.join("link.glsl").is_symlink());
        assert!(root.join("directory.glsl").is_dir());
        assert_eq!(
            fs::read_dir(root).unwrap().count(),
            4,
            "staging file leaked"
        );
    }

    #[test]
    fn compiler_error_cancellation_and_success_preserve_exact_validated_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let helper = root.join("compiler");
        let shebang = include_str!("controller/mock_renderer.py")
            .lines()
            .next()
            .unwrap();
        fs::write(
            &helper,
            format!(
                r#"{shebang}
import sys
assert sys.argv[1:] == ['--validate-glsl']
source = sys.stdin.read()
print('papertoy-validate/1: fixture', file=sys.stderr)
if 'rejectMe' in source:
    print('error: fragment compile: rejectMe', file=sys.stderr)
    sys.exit(2)
assert source == {GLSL:?}
"#
            ),
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let (sender, incoming) = sync_channel(1);
        let mut s = Settings {
            window_open: true,
            library: root.into(),
            validator: Some(sender),
            ..Default::default()
        };
        let mut tx = Tx::default();
        open(&mut s, &mut tx);
        let submit_job = |s: &mut Settings| {
            submit(s);
            let validator::Request::LocalGlsl(work) = incoming.try_recv().unwrap() else {
                panic!()
            };
            work.job
        };
        let dest = root.join("my-shader.glsl");
        s.glsl_import.name = TextEdit::new("My Shader");
        s.glsl_import.paste = TextEdit::new("rejectMe");
        fs::write(&dest, b"old contents").unwrap();
        let invalid = submit_job(&mut s);
        let result = invalid.run(&helper);
        finish(&mut s, &mut tx, invalid, result);
        assert!(
            s.glsl_import.notice.contains("rejectMe"),
            "{}",
            s.glsl_import.notice
        );
        assert_eq!(fs::read(&dest).unwrap(), b"old contents");
        s.glsl_import.paste = TextEdit::new(GLSL);
        let existing = submit_job(&mut s);
        let result = existing.run(&helper);
        finish(&mut s, &mut tx, existing, result);
        assert!(s.glsl_import.notice.contains("already exists"));
        assert_eq!(fs::read(&dest).unwrap(), b"old contents");
        fs::remove_file(&dest).unwrap();

        let source = root.join("chosen.frag");
        fs::write(&source, GLSL).unwrap();
        s.glsl_import.file = Some(source.clone());
        let valid = submit_job(&mut s);
        let checked = valid
            .check(|bytes| validator::validate_import(&helper, bytes, &valid.cancelled))
            .unwrap();
        fs::write(&source, b"changed since validation").unwrap();
        let result = valid.publish(&checked, || ());
        finish(&mut s, &mut tx, valid, result);
        assert_eq!(fs::read(&dest).unwrap(), GLSL.as_bytes());
        assert_eq!(s.workspace, Workspace::Local);
        assert_eq!(s.available(), Some(&dest));
    }

    #[test]
    fn cancel_while_worker_is_staging_prevents_publication_and_cleans_temp_file() {
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("delayed.glsl");
        let job = Arc::new(Job {
            root: dir.path().into(),
            filename: "delayed.glsl".into(),
            source: Source::Paste(Arc::from(GLSL.as_bytes())),
            cancelled: AtomicBool::new(false),
        });
        let mut s = Settings {
            window_open: true,
            ..Default::default()
        };
        let mut tx = Tx::default();
        open(&mut s, &mut tx);
        s.glsl_import.pending = Some(job.clone());
        let (staged, at_commit) = sync_channel(1);
        let (release, proceed) = sync_channel(1);
        let worker_job = job.clone();
        let worker = std::thread::spawn(move || {
            let bytes = worker_job.check(|_| Ok(())).unwrap();
            worker_job.publish(&bytes, || {
                staged.send(()).unwrap();
                proceed.recv_timeout(Duration::from_secs(3)).unwrap();
            })
        });
        at_commit.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(!dest.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        // A UI edit cancels without waiting for the blocked publish worker.
        s.glsl_import.edited();
        assert!(!s.glsl_import.pending());
        release.send(()).unwrap();
        let result = worker.join().unwrap();
        assert_eq!(result.unwrap_err(), "Import canceled.");
        assert!(!dest.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        // Even a stale success cannot select anything in a later panel.
        finish(&mut s, &mut tx, job, Ok(dest));
        assert_eq!(s.workspace, Workspace::LocalGlsl);
        assert!(s.glsl_import.notice.is_empty());
    }

    #[test]
    fn canceled_import_keeps_quit_waiting_while_publication_is_stalled() {
        use std::time::{Duration, Instant};
        let library = tempfile::tempdir().unwrap();
        let (validator, requests) = sync_channel(1);
        let (alive, quit_workers) = std::sync::mpsc::channel();
        let mut s = Settings {
            library: library.path().into(),
            window_open: true,
            validator: Some(validator),
            quit_workers: Some(quit_workers),
            // All optional engines and other Quit-wait conditions are off.
            ..Default::default()
        };
        assert!(
            s.paperx_renderer.is_none() && s.pipes_renderer.is_none() && s.drop_renderer.is_none()
        );
        let mut tx = Tx::default();
        open(&mut s, &mut tx);
        s.glsl_import.name = TextEdit::new("blocked");
        s.glsl_import.paste = TextEdit::new(GLSL);
        submit(&mut s);
        assert!(s.glsl_import_activity.busy());
        // A rejected submission must not keep a phantom activity ticket.
        s.glsl_import.cancel();
        submit(&mut s); // the first request still fills the queue
        assert!(!s.glsl_import.pending());
        let validator::Request::LocalGlsl(work) = requests.try_recv().unwrap() else {
            panic!()
        };
        drop(work);
        assert!(!s.glsl_import_activity.busy());

        submit(&mut s);
        let (staged, at_commit) = sync_channel(1);
        let (completed, completion) = sync_channel(1);
        let stop = s.stop.clone();
        let worker = std::thread::spawn(move || {
            let _alive = alive;
            let validator::Request::LocalGlsl(work) = requests.try_recv().unwrap() else {
                panic!()
            };
            let bytes = work.job.check(|_| Ok(())).unwrap();
            let result = work.job.publish(&bytes, || {
                staged.send(()).unwrap();
                let deadline = Instant::now() + Duration::from_secs(3);
                while !stop.load(Ordering::Acquire) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(stop.load(Ordering::Acquire));
                std::thread::sleep(Duration::from_millis(75));
            });
            drop(work);
            completed.send(result).unwrap();
        });
        at_commit.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(fs::read_dir(library.path()).unwrap().count(), 0);
        close(&mut s, &mut tx); // the real Cancel action clears the panel
        assert!(!s.glsl_import.pending() && s.glsl_import_activity.busy());
        crate::quit(&mut s);
        let completed_before_quit_returned = completion.try_recv();
        worker.join().unwrap();
        assert!(s.quit_workers.is_none() && !s.glsl_import_activity.busy());
        assert_eq!(
            completed_before_quit_returned.unwrap().unwrap_err(),
            "Import canceled."
        );
        assert_eq!(fs::read_dir(library.path()).unwrap().count(), 0);
    }

    #[test]
    fn abrupt_exit_before_import_commit_leaves_no_shader_or_staging_name() {
        const ROOT: &str = "RUNEPAPER_TEST_ABRUPT_IMPORT_DIR";
        const EXIT: i32 = 72;
        if let Some(root) = std::env::var_os(ROOT) {
            let root = PathBuf::from(root);
            editor::publish_import(&root, "abrupt.glsl", GLSL.as_bytes(), || {
                assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
                // Like Rune's process exit, do not run Rust destructors.
                std::process::exit(EXIT);
            })
            .unwrap();
            panic!("did not stop before commit");
        }
        let dir = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "glsl_import::tests::abrupt_exit_before_import_commit_leaves_no_shader_or_staging_name"])
            .env(ROOT, dir.path())
            .status().unwrap();
        assert_eq!(status.code(), Some(EXIT));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
