// SPDX-License-Identifier: GPL-3.0-only
//! Read and validate an explicit pair on the validator worker. Publish only
//! the bytes it checked, and only while that exact request is still current.
use crate::{
    Settings, bundle,
    catalog::Command,
    controller::Quiet,
    editor,
    settings::{Page, Workspace},
    validator, wire,
};
use rune::{
    El, FileDialogOptions, LiveRegion, ScrollSpec, TextEdit, Tx, col, row, text, tok::space,
};
use rune_kit::{Button, ButtonVariant, Kit, TextInput};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default)]
pub struct Panel {
    paths: [TextEdit; 2],
    name: TextEdit,
    picker: Option<usize>,
    pending: Option<Arc<Project>>,
    notice: String,
}

impl Panel {
    pub(super) fn cancel_apply(&mut self) {
        if self.pending.as_ref().is_some_and(|job| job.apply.is_some()) {
            self.cancel_pending();
        }
    }

    pub(super) fn cancel_pending(&mut self) {
        if let Some(job) = self.pending.take() {
            job.cancelled.store(true, Ordering::Release);
            self.notice = "Import canceled. Choose an import action again to continue.".into();
        }
        self.picker = None;
    }

    fn edited(&mut self) {
        self.cancel_pending();
        self.notice.clear();
    }

    pub fn leave(&mut self) {
        self.edited();
        *self = Self::default();
    }
}

#[derive(Clone, Copy)]
enum Format {
    Bundle,
    Flat,
}

pub struct Project {
    image: PathBuf,
    common: PathBuf,
    name: String,
    format: Format,
    apply: Option<((Quiet, u64), u64)>,
    cancelled: AtomicBool,
}

fn glsl(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("glsl"))
}

fn read(path: &Path, pass: &str) -> Result<String, String> {
    if !path.is_absolute() || !glsl(path) {
        return Err(format!(
            "Choose a {pass} .glsl file or enter its absolute path."
        ));
    }
    let bytes = wire::read_library_source(path)
        .map_err(|e| format!("Cannot read {pass} ({}): {e}", path.display()))?;
    String::from_utf8(bytes).map_err(|e| format!("{pass}: {e}"))
}

impl Project {
    fn encode(&self) -> Result<Vec<u8>, String> {
        let image = read(&self.image, "Image")?;
        if self.image == self.common {
            return Err("Choose different files for Image and Common.".into());
        }
        let common = read(&self.common, "Common")?;
        match self.format {
            Format::Bundle => bundle::Manifest {
                version: 1,
                common: Some(common),
                image: bundle::Pass {
                    source: image,
                    channels: vec![],
                },
                buffers: vec![],
                assets: vec![],
            }
            .encode(&[])
            .map_err(|e| e.to_string()),
            Format::Flat => {
                let source = format!("// --- Common ---\n{common}\n\n// --- Image ---\n{image}\n");
                if source.len() > validator::MAX_SOURCE {
                    return Err("Flattened GLSL exceeds 1 MiB including separators.".into());
                }
                Ok(source.into_bytes())
            }
        }
    }

    pub fn validate(&self, helper: &Path) -> Result<Vec<u8>, String> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err("Import cancelled.".into());
        }
        let bytes = self.encode()?;
        validator::validate_import(helper, &bytes, &self.cancelled)?;
        Ok(bytes)
    }

    fn publish(&self, root: &Path, bytes: &[u8]) -> Result<String, String> {
        let (ext, result) = match self.format {
            Format::Bundle => ("ptbundle", editor::create_bundle(root, &self.name, bytes)),
            Format::Flat => (
                "glsl",
                editor::create(
                    root,
                    &self.name,
                    std::str::from_utf8(bytes).map_err(|e| e.to_string())?,
                ),
            ),
        };
        let filename = format!("{}.{ext}", self.name);
        match result {
            Ok(()) => Ok(filename),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
                "{filename} already exists. Choose another project name."
            )),
            Err(e) => Err(format!("Cannot save {filename}: {e}")),
        }
    }
}

const ACTION: &str = "Import Image + Common";
const LABELS: [&str; 2] = ["Image shader", "Common shader"];

pub fn open(s: &mut Settings, tx: &mut Tx) {
    s.switch_workspace(Workspace::Import);
    if let Some(path) = s.available().filter(|p| glsl(p)) {
        s.common_import.paths[0] = TextEdit::new(path.to_string_lossy().into_owned());
    }
    tx.focus(LABELS[0], true);
}

fn close(s: &mut Settings, tx: &mut Tx) {
    s.switch_workspace(Workspace::Local);
    tx.focus(ACTION, true);
    tx.scroll_into_view(ACTION);
}

pub(super) fn apply_enabled(s: &Settings) -> bool {
    s.common_import.pending.is_none() && s.import_apply_blocked().is_none()
}

pub(super) fn apply(s: &mut Settings) {
    submit(s, Format::Bundle, true);
}

fn submit(s: &mut Settings, format: Format, apply: bool) {
    if s.page != Page::Wallpaper || s.workspace != Workspace::Import {
        return;
    }
    if apply && let Some(reason) = s.import_apply_blocked() {
        s.common_import.notice = reason.into();
        return;
    }
    let apply = s
        .apply_intent()
        .filter(|_| apply)
        .map(|intent| (intent, s.generation));
    let panel = &mut s.common_import;
    if panel.pending.is_some() {
        return;
    }
    if let Err(e) = editor::check_stem(&panel.name.text) {
        panel.notice = format!("Project name: {e}");
        return;
    }
    let job = Arc::new(Project {
        image: panel.paths[0].text.as_str().into(),
        common: panel.paths[1].text.as_str().into(),
        name: panel.name.text.clone(),
        format,
        apply,
        cancelled: AtomicBool::new(false),
    });
    if s.validator.as_ref().is_some_and(|tx| {
        tx.try_send(validator::Request::Project(job.clone()))
            .is_ok()
    }) {
        panel.notice = "Validating Image + Common…".into();
        panel.pending = Some(job);
    } else {
        panel.notice = "Validator unavailable or busy. Try again shortly.".into();
    }
}

pub fn finish(s: &mut Settings, tx: &mut Tx, job: Arc<Project>, result: Result<Vec<u8>, String>) {
    if s.page != Page::Wallpaper || s.workspace != Workspace::Import {
        return;
    }
    let panel = &mut s.common_import;
    if !panel
        .pending
        .as_ref()
        .is_some_and(|active| Arc::ptr_eq(active, &job))
    {
        return;
    }
    panel.pending = None;
    if let Some((intent, generation)) = job.apply {
        if s.apply_intent() != Some(intent) || s.generation != generation {
            s.common_import.notice =
                "Apply canceled. Choose Save & Apply again to continue.".into();
            return;
        }
        if let Some(reason) = s.import_apply_blocked() {
            s.common_import.notice = reason.into();
            return;
        }
    }
    match result.and_then(|bytes| Ok((job.publish(&s.library, &bytes)?, blake3::hash(&bytes)))) {
        Ok((filename, digest)) if job.apply.is_some() => {
            s.apply_import(s.library.join(filename), digest);
            s.catalog_command(Command::Open);
        }
        Ok((filename, _)) => {
            s.saved_shader_notice = format!("Saved {filename}. Wallpaper unchanged.");
            s.library_search = Default::default();
            close(s, tx);
            s.catalog_command(Command::Open);
        }
        Err(message) => {
            s.common_import.notice = message;
            tx.scroll_into_view("import-diagnostic");
        }
    }
}

fn browse(s: &mut Settings, tx: &mut Tx, slot: usize) {
    tx.open_file(
        FileDialogOptions {
            title: format!("Choose {}", LABELS[slot]),
            directory: Some(s.library.clone()),
            ..Default::default()
        }
        .filter("GLSL", &["glsl", "GLSL"]),
        move |s: &mut Settings, result, _| {
            if s.page != Page::Wallpaper || s.workspace != Workspace::Import {
                return;
            }
            let panel = &mut s.common_import;
            match result {
                Ok(Some(path)) => {
                    panel.edited();
                    match path.to_str() {
                        Some(path) => panel.paths[slot] = TextEdit::new(path),
                        None => panel.notice = "Choose a file with a UTF-8 path.".into(),
                    }
                }
                Ok(None) => (),
                Err(_) => {
                    panel.notice =
                        "File chooser unavailable. Enter the absolute path or choose from Local."
                            .into()
                }
            }
        },
    );
}

pub fn view(s: &Settings, k: &Kit) -> El {
    let p = &s.common_import;
    let label = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_base);
    let mut panel = col().gap(space::S2)
        .child(text(ACTION).role("heading").font(k.ty.body_medium).color(k.c.text_base))
        .child(label("Choose two saved .glsl files. Only Image and Common are included, not buffers or textures. The originals and wallpaper stay unchanged."));
    for (slot, title) in LABELS.into_iter().enumerate() {
        panel = panel.child(label(title)).child(
            row()
                .w_full()
                .gap(space::S2)
                .items_center()
                .flex_wrap()
                .child(
                    TextInput::new(&p.paths[slot])
                        .label(title)
                        .placeholder("Absolute .glsl path")
                        .on_edit(move |s: &mut Settings| &mut s.common_import.paths[slot])
                        .on_change(|s: &mut Settings, _| s.common_import.edited())
                        .build(k)
                        .key(title)
                        .grow(1.)
                        .min_w(120.),
                )
                .child(
                    Button::new("From Local")
                        .pressed(p.picker == Some(slot))
                        .on_press(move |s: &mut Settings| {
                            let picker = &mut s.common_import.picker;
                            *picker = (*picker != Some(slot)).then_some(slot);
                        })
                        .build(k)
                        .label(format!("Choose {title} from Local"))
                        .key(format!("local-{slot}"))
                        .press_on_return(),
                )
                .child(
                    Button::new("Browse…")
                        .on_press_tx(move |s: &mut Settings, tx| browse(s, tx, slot))
                        .build(k)
                        .label(format!("Browse for {title}"))
                        .key(format!("browse-{slot}"))
                        .press_on_return(),
                ),
        );
        if p.picker == Some(slot) {
            let mut list = col().w_full().gap(space::S1);
            let mut files = s
                .listing
                .picker_files()
                .filter(|path| glsl(path))
                .peekable();
            if files.peek().is_none() {
                list = list.child(label(
                    "No local .glsl files. Browse or enter a path instead.",
                ));
            }
            for path in files {
                let value = path.to_string_lossy().into_owned();
                list = list.child(
                    Button::new(crate::settings::shader_label(s, path))
                        .on_press_tx(move |s: &mut Settings, tx| {
                            s.common_import.edited();
                            s.common_import.paths[slot] = TextEdit::new(value.clone());
                            tx.focus(title, true);
                        })
                        .build(k)
                        .key(format!("pick:{}", path.display()))
                        .press_on_return(),
                );
            }
            panel = panel.child(
                col()
                    .w_full()
                    .h(144.)
                    .scroll(ScrollSpec::default())
                    .child(list),
            );
        }
    }
    let intent = s.apply_intent();
    let apply_blocked = s.import_apply_blocked();
    panel
        .child(label("Project name"))
        .child(
            TextInput::new(&p.name)
                .label("Project name")
                .placeholder("Name without extension")
                .on_edit(|s: &mut Settings| &mut s.common_import.name)
                .on_change(|s: &mut Settings, _| s.common_import.edited())
                .build(k)
                .key("project-name")
                .w_full(),
        )
        .child(
            row()
                .gap(space::S2)
                .flex_wrap()
                .child(
                    Button::new("Save as .ptbundle")
                        .disabled(p.pending.is_some())
                        .on_press(|s: &mut Settings| submit(s, Format::Bundle, false))
                        .build(k)
                        .key("Save as .ptbundle")
                        .press_on_return(),
                )
                .child(
                    Button::new("Save flattened .glsl")
                        .disabled(p.pending.is_some())
                        .on_press(|s: &mut Settings| submit(s, Format::Flat, false))
                        .build(k)
                        .key("Save flattened .glsl")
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
                )
                .child(
                    Button::new("Cancel")
                        .on_press_tx(close)
                        .build(k)
                        .key("cancel-import")
                        .press_on_return(),
                ),
        )
        .child(label(
            "Save & Apply saves a .ptbundle and sets it as your wallpaper.",
        ))
        .children(apply_blocked.map(label))
        .children((!p.notice.is_empty()).then(|| {
            label(&p.notice)
                .key("import-diagnostic")
                .live_region(LiveRegion::Polite)
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validator::Request;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        sync::mpsc::sync_channel,
    };

    const COMMON: &str = "vec4 color() { return vec4(1.0); } // no final newline";
    const IMAGE: &str = "void mainImage(out vec4 c, in vec2 p) { c = color(); }";

    fn fixture(root: &Path) -> Settings {
        let image = root.join("Image.glsl");
        let common = root.join("common.glsl");
        fs::write(&image, IMAGE).unwrap();
        fs::write(&common, COMMON).unwrap();
        let mut s = Settings {
            library: root.into(),
            window_open: true,
            ..Default::default()
        };
        s.refresh(Arc::new(crate::catalog::Listing {
            files: vec![image, common, root.join("other.ptbundle")],
            ..Default::default()
        }));
        s
    }

    // Check the argv/stdin contract in ordinary cargo and Nix tests. The
    // packaged run exercises the same cases with the real sandbox instead.
    fn helper(root: &Path) -> PathBuf {
        if let Some(path) = std::env::var_os("PAPERTOY_TEST_STILL_HELPER") {
            return path.into();
        }
        let python = std::process::Command::new("python3")
            .args(["-c", "import sys; print(sys.executable)"])
            .output()
            .unwrap();
        let path = root.join("validate");
        fs::write(
            &path,
            format!(
                r#"#!{}
import sys
data = sys.stdin.buffer.read()
assert sys.argv[1:] == ['--validate-glsl'] + (['--bundle'] if data.startswith(b'PTBND001') else [])
print('papertoy-validate/1: fixture', file=sys.stderr)
if b'missingBuffer' in data:
    print('[Image] error: fragment compile: missingBuffer', file=sys.stderr)
    sys.exit(2)
"#,
                String::from_utf8(python.stdout).unwrap().trim()
            ),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[test]
    fn both_formats_validate_exact_bytes_and_keep_inputs_on_failure_or_collision() {
        for (format, ext) in [(Format::Bundle, "ptbundle"), (Format::Flat, "glsl")] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let mut s = fixture(root);
            let helper = helper(root);
            let (tx, rx) = sync_channel(1);
            s.validator = Some(tx);
            let mut ui = Tx::default();
            let output = root.join(format!("Combined.{ext}"));
            let image = root.join("Image.glsl");
            let common = root.join("common.glsl");
            let start = |s: &mut Settings| {
                submit(s, format, false);
                let Request::Project(job) = rx.try_recv().unwrap() else {
                    panic!()
                };
                job
            };
            open(&mut s, &mut ui);
            assert!(s.common_import.paths[1].text.is_empty());
            s.common_import.name = TextEdit::new("Combined");
            s.common_import.paths[1] = TextEdit::new(common.to_str().unwrap());
            fs::write(&image, IMAGE.replace("color()", "missingBuffer()")).unwrap();
            let job = start(&mut s);
            let result = job.validate(&helper);
            finish(&mut s, &mut ui, job, result);
            assert!(
                s.common_import.notice.contains("Invalid GLSL"),
                "{}",
                s.common_import.notice
            );
            assert_eq!(s.workspace, Workspace::Import);
            assert_eq!(s.common_import.paths[0].text, image.to_str().unwrap());
            assert_eq!(s.common_import.paths[1].text, common.to_str().unwrap());
            assert_eq!(s.common_import.name.text, "Combined");
            assert!(!output.exists());
            fs::write(&image, IMAGE).unwrap();
            let job = start(&mut s);
            let bytes = job.validate(&helper).unwrap();
            match format {
                Format::Bundle => {
                    assert!(bytes.starts_with(b"PTBND001"));
                    let (m, payload) = bundle::decode(&bytes).unwrap();
                    assert_eq!(m.version, 1);
                    assert_eq!(m.common.as_deref(), Some(COMMON));
                    assert_eq!(m.image.source, IMAGE);
                    assert!(
                        m.image.channels.is_empty()
                            && m.buffers.is_empty()
                            && m.assets.is_empty()
                            && payload.is_empty()
                    );
                }
                Format::Flat => assert_eq!(
                    bytes,
                    format!("// --- Common ---\n{COMMON}\n\n// --- Image ---\n{IMAGE}\n")
                        .as_bytes()
                ),
            }
            fs::write(&output, "existing").unwrap();
            finish(&mut s, &mut ui, job, Ok(bytes.clone()));
            assert_eq!(fs::read(&output).unwrap(), b"existing");
            assert!(s.common_import.notice.contains("already exists"));
            s.common_import.name = TextEdit::new("Retry");
            let job = start(&mut s);
            let result = job.validate(&helper);
            fs::write(&image, "changed after validation").unwrap();
            finish(&mut s, &mut ui, job, result);
            assert_eq!(s.workspace, Workspace::Local);
            assert_eq!(fs::read(root.join(format!("Retry.{ext}"))).unwrap(), bytes);
            assert_eq!(s.draft, Some(image));
            assert_eq!(fs::read_to_string(&common).unwrap(), COMMON);
        }
    }

    #[test]
    fn bounded_nofollow_inputs_and_combined_limits_include_flat_headers() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut job = Project {
            image: root.join("Image.glsl"),
            common: root.join("common.glsl"),
            name: "Output".into(),
            format: Format::Bundle,
            apply: None,
            cancelled: AtomicBool::new(false),
        };
        fs::write(&job.image, IMAGE).unwrap();
        symlink(&job.image, &job.common).unwrap();
        assert!(job.encode().unwrap_err().contains("Cannot read Common"));
        fs::remove_file(&job.common).unwrap();
        fs::write(&job.common, vec![b'a'; validator::MAX_SOURCE + 1]).unwrap();
        assert!(job.encode().unwrap_err().contains("Cannot read Common"));
        fs::write(&job.common, vec![b'a'; validator::MAX_SOURCE]).unwrap();
        assert!(job.encode().unwrap_err().contains("1 MiB"));
        fs::write(&job.common, vec![b'a'; validator::MAX_SOURCE - IMAGE.len()]).unwrap();
        assert!(job.encode().is_ok());
        job.format = Format::Flat;
        assert!(job.encode().unwrap_err().contains("1 MiB"));
        job.common = job.image.clone();
        assert!(job.encode().unwrap_err().contains("different"));
    }

    #[test]
    fn hidden_pages_cancel_project_publication_but_keep_import_fields() {
        for page in [Page::AppSettings, Page::Experimental] {
            let dir = tempfile::tempdir().unwrap();
            let mut s = fixture(dir.path());
            let (tx, rx) = sync_channel(1);
            s.validator = Some(tx);
            let mut ui = Tx::default();
            open(&mut s, &mut ui);
            s.common_import.paths[1] =
                TextEdit::new(dir.path().join("common.glsl").to_str().unwrap());
            s.common_import.name = TextEdit::new("Merged");
            submit(&mut s, Format::Flat, false);
            let Request::Project(job) = rx.try_recv().unwrap() else {
                panic!()
            };
            let bytes = job.encode().unwrap();
            s.switch_page(page);
            assert!(job.cancelled.load(Ordering::Acquire));
            assert!(s.common_import.pending.is_none());
            finish(&mut s, &mut ui, job.clone(), Ok(bytes.clone()));
            s.switch_page(Page::Wallpaper);
            finish(&mut s, &mut ui, job, Ok(bytes));
            assert!(!dir.path().join("Merged.glsl").exists());
            assert_eq!(s.workspace, Workspace::Import);
            assert_eq!(s.common_import.name.text, "Merged");
            assert!(!s.common_import.paths[1].text.is_empty());
        }
    }

    #[test]
    fn save_apply_from_quiet_uses_validated_bundle_and_discards_stale_intent() {
        use crate::controller::{Action, Job, Report, ShaderSource};
        use papertoy_profile_store::DisplayTarget;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut s = fixture(root);
        let (validator, requests) = sync_channel(1);
        let (worker, jobs) = sync_channel(1);
        s.validator = Some(validator);
        s.worker = Some(worker);
        s.generation = 1;
        s.output = Some(DisplayTarget::All);
        s.quiet = Quiet::On;
        let mut tx = Tx::default();
        open(&mut s, &mut tx);
        s.common_import.paths[1] = TextEdit::new(root.join("common.glsl").to_str().unwrap());
        s.common_import.name = TextEdit::new("Combined");
        let start = |s: &mut Settings| {
            submit(s, Format::Bundle, true);
            let Request::Project(job) = requests.try_recv().unwrap() else {
                panic!()
            };
            job
        };
        let stale = start(&mut s);
        let bytes = stale.encode().unwrap();
        s.report(Report {
            quiet: Quiet::On,
            quiet_epoch: 2,
            quiet_event: true,
            ..Default::default()
        });
        assert!(stale.cancelled.load(Ordering::Acquire));
        finish(&mut s, &mut tx, stale, Ok(bytes.clone()));
        let path = root.join("Combined.ptbundle");
        assert!(!path.exists() && jobs.try_recv().is_err());

        let job = start(&mut s);
        finish(&mut s, &mut tx, job, Ok(bytes.clone()));
        let Job(2, Action::ExitQuietThen(inner), 2) = jobs.try_recv().unwrap() else {
            panic!()
        };
        assert!(
            matches!(*inner, Action::Apply(ShaderSource::Imported(saved, hash), ..) if saved == path && hash == blake3::hash(&bytes))
        );
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn local_picker_and_cancel_preserve_workspace_and_ignore_late_success() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut s = fixture(root);
        let (tx, rx) = sync_channel(1);
        s.validator = Some(tx);
        let mut rt = rune::Runtime::new(
            s,
            crate::settings::view,
            (900., 650.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        let click = |rt: &mut rune::Runtime<Settings>, key: &str| {
            // Opening the picker moves the project field below the new rows.
            rt.settle_all();
            rt.frame(0.);
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
        };
        click(&mut rt, ACTION);
        assert_eq!(rt.state.workspace, Workspace::Import);
        click(&mut rt, "local-1");
        assert!(
            rt.find(&format!("pick:{}", root.join("other.ptbundle").display()))
                .is_none()
        );
        click(
            &mut rt,
            &format!("pick:{}", root.join("common.glsl").display()),
        );
        assert_eq!(
            rt.state.common_import.paths[1].text,
            root.join("common.glsl").to_str().unwrap()
        );
        click(&mut rt, "project-name");
        rt.paste("Combined");
        rt.frame(0.);
        click(&mut rt, "Save as .ptbundle");
        let Request::Project(job) = rx.try_recv().unwrap() else {
            panic!()
        };
        let bytes = job.encode().unwrap();
        click(&mut rt, "cancel-import");
        assert!(job.cancelled.load(Ordering::Acquire));
        rt.update(move |s, tx| finish(s, tx, job, Ok(bytes)));
        rt.frame(0.);
        assert_eq!(rt.state.workspace, Workspace::Local);
        assert!(rt.find("library-search").is_some());
        assert!(!root.join("Combined.ptbundle").exists());
    }
}
