mod clipboard;
mod config;
mod document;
mod media;
mod profile;
mod render;
mod search;
mod stream;

use config::Config;
use document::Format;
use render::{Position, Renderer};
use softbuffer::{Context, Surface};
use std::{
    env,
    ffi::OsString,
    fs::File,
    io::{self, IsTerminal, Read},
    num::NonZeroU32,
    path::PathBuf,
    process::ExitCode,
    rc::Rc,
    sync::{Arc, Mutex, mpsc},
    thread::JoinHandle,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{CursorIcon, Window, WindowId},
};

const HELP: &str = "Usage: quidoc [-f markdown|plain|html] [--config FILE] [--no-local-images] [--web-images] [FILE|-]\n\
Reads a file or streams piped stdin. Markdown (GFM) is the default.\n\
Scroll using wheel, arrows, j/k, Space, Page Up/Down, or Home/End. End follows a live stream.\n\
Find text with Ctrl-F or /, then Enter / Shift-Enter. Ctrl-R toggles regex in Find.\n\
Use +, -, or 0 to zoom, and q or Escape to close.";
const MAX_INPUT: u64 = 16 * 1024 * 1024;
const PARALLEL_PARSE_FROM: usize = 32 * 1024;
const PREVIEW_FROM: usize = 384 * 1024;

#[derive(Debug, Default)]
struct Args {
    format: Format,
    path: Option<PathBuf>,
    config: Option<PathBuf>,
    local_images: Option<bool>,
    web_images: bool,
}

enum Action {
    Show(Args),
    Help,
    Version,
}

fn cli(args: impl IntoIterator<Item = OsString>) -> Result<Action, String> {
    let mut result = Args::default();
    let mut options = true;
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if options {
            if arg == "--" {
                options = false;
                continue;
            }
            if arg == "--help" || arg == "-h" {
                return Ok(Action::Help);
            }
            if arg == "--version" || arg == "-V" {
                return Ok(Action::Version);
            }
            if arg == "--web-images" {
                result.web_images = true;
                continue;
            }
            if arg == "--local-images" || arg == "--no-local-images" {
                result.local_images = Some(arg == "--local-images");
                continue;
            }
            if arg == "--config" {
                result.config = Some(iter.next().ok_or("--config needs a path")?.into());
                continue;
            }
            if arg == "--format"
                || arg == "-f"
                || arg.to_str().is_some_and(|s| s.starts_with("--format="))
            {
                let value =
                    if let Some(value) = arg.to_str().and_then(|s| s.strip_prefix("--format=")) {
                        value.into()
                    } else {
                        iter.next().ok_or("-f needs a format")?
                    };
                result.format = match value.to_str() {
                    Some("md" | "markdown" | "gfm") => Format::Markdown,
                    Some("plain" | "text" | "txt") => Format::Plain,
                    Some("html") => Format::Html,
                    _ => {
                        return Err(format!(
                            "unknown format {:?}; use markdown, plain, or html",
                            value
                        ));
                    }
                };
                continue;
            }
            if arg != "-" && arg.to_string_lossy().starts_with('-') {
                return Err(format!("unknown option {arg:?}; see --help"));
            }
        }
        if result.path.is_some() {
            return Err("expected one file or stdin; see --help".into());
        }
        result.path = Some(arg.into());
    }
    Ok(Action::Show(result))
}

fn read_input(args: &Args) -> Result<(String, String), String> {
    let path = args.path.as_deref().filter(|p| p.as_os_str() != "-");
    let mut bytes = Vec::with_capacity(4096);
    let title = if let Some(path) = path {
        File::open(path)
            .and_then(|file| file.take(MAX_INPUT + 1).read_to_end(&mut bytes))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        format!(
            "{} · quidoc",
            path.file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
        )
    } else {
        io::stdin()
            .lock()
            .take(MAX_INPUT + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("stdin: {e}"))?;
        "quidoc".into()
    };
    if bytes.len() as u64 > MAX_INPUT {
        return Err("input exceeds the 16 MiB limit".into());
    }
    Ok((decode_input(bytes), title))
}

fn decode_input(mut bytes: Vec<u8>) -> String {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let little_endian = bytes[0] == 0xff;
        let words = bytes[2..].chunks(2).map(|chunk| match chunk {
            [a, b] if little_endian => u16::from_le_bytes([*a, *b]),
            [a, b] => u16::from_be_bytes([*a, *b]),
            _ => 0xfffd,
        });
        char::decode_utf16(words)
            .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    } else {
        if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
            bytes.drain(..3);
        }
        String::from_utf8(bytes)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
    }
}

enum AppEvent {
    Image(usize, String, Option<image::RgbaImage>),
    Stream,
    Document(Vec<document::Block>),
    Fallback(cosmic_text::fontdb::Database, String),
    Pattern(search::PatternResult),
}

struct PointerDown {
    coordinates: (f32, f32),
    anchor: Option<Position>,
    link: Option<Arc<str>>,
    moved: bool,
    double: bool,
}

struct Viewer {
    title: String,
    window: Option<Rc<Window>>,
    surface: Option<Surface<Rc<Window>, Rc<Window>>>,
    renderer: Renderer,
    size: (u32, u32),
    error: Option<String>,
    first_frame: bool,
    image_root: Option<PathBuf>,
    image_workers: [Option<mpsc::Sender<(usize, String)>>; 2],
    proxy: EventLoopProxy<AppEvent>,
    cursor: Option<(f32, f32)>,
    modifiers: ModifiersState,
    pointer_down: Option<PointerDown>,
    initial_document: Option<JoinHandle<Vec<document::Block>>>,
    full_document: Option<(String, Format, bool, bool)>,
    loading: bool,
    stream_update: Option<Arc<Mutex<Option<stream::Update>>>>,
    stream_live: bool,
    stream_waiting: bool,
    stream_changed: bool,
    search_worker: Option<mpsc::Sender<search::PatternJob>>,
    last_click: Option<(Instant, (f32, f32))>,
}

impl Viewer {
    fn finish_document_in_background(&mut self) {
        if let Some((input, format, local, web)) = self.full_document.take() {
            let proxy = self.proxy.clone();
            std::thread::spawn(move || {
                profile::mark("full_parse_start");
                let blocks = document::parse(&input, format, local, web);
                profile::mark("full_parse_end");
                let _ = proxy.send_event(AppEvent::Document(blocks));
            });
        }
    }

    fn apply_stream_update(&mut self) -> bool {
        let Some(update) = self
            .stream_update
            .as_ref()
            .and_then(|slot| slot.lock().unwrap().take())
        else {
            return false;
        };
        if let Some(blocks) = update.blocks {
            self.stream_waiting = blocks.is_empty();
            if self.renderer.update_stream(blocks) {
                self.stream_changed = true;
                self.pointer_down = None;
                self.last_click = None;
            }
        }
        if let Some(end) = update.end {
            self.stream_live = false;
            self.stream_waiting = false;
            let notice = match end {
                stream::End::Eof => None,
                stream::End::Limit => {
                    Some("stdin exceeds the 16 MiB limit; showing the first 16 MiB".into())
                }
                stream::End::ReadError(error) => Some(format!("stdin: {error}")),
            };
            if let Some(notice) = notice {
                eprintln!("quidoc: {notice}");
                self.title.push_str(" (stdin stopped)");
                if let Some(window) = &self.window {
                    window.set_title(&self.title);
                }
            }
        }
        true
    }

    fn queue_pattern(&mut self, job: search::PatternJob) {
        let worker = self.search_worker.get_or_insert_with(|| {
            let (send, receive) = mpsc::channel::<search::PatternJob>();
            let proxy = self.proxy.clone();
            std::thread::spawn(move || {
                while let Ok(job) = receive.recv() {
                    if let Some(result) = job.run()
                        && proxy.send_event(AppEvent::Pattern(result)).is_err()
                    {
                        break;
                    }
                }
            });
            send
        });
        let _ = worker.send(job);
    }

    fn queue_images(&mut self) {
        for (block, source) in self.renderer.next_images() {
            let web = media::web_url(&source);
            let queue = self.image_workers[usize::from(web)].get_or_insert_with(|| {
                let (send, receive) = mpsc::channel::<(usize, String)>();
                let root = self.image_root.clone();
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let client = web.then(media::web_client);
                    let root = root.and_then(|p| p.canonicalize().ok());
                    while let Ok((block, source)) = receive.recv() {
                        let image = match &client {
                            Some(client) => media::load_web(client, &source),
                            None => root.as_deref().and_then(|root| media::load(root, &source)),
                        };
                        if proxy
                            .send_event(AppEvent::Image(block, source, image))
                            .is_err()
                        {
                            break;
                        }
                    }
                });
                send
            });
            let _ = queue.send((block, source));
        }
    }
}

impl ApplicationHandler<AppEvent> for Viewer {
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::Stream if !self.apply_stream_update() => return,
            AppEvent::Stream => {}
            AppEvent::Pattern(result) => self.renderer.pattern_ready(result),
            AppEvent::Image(block, source, image) => {
                self.renderer.image_ready(block, &source, image)
            }
            AppEvent::Fallback(db, locale) => {
                self.renderer.fallback_ready(db, locale);
                self.pointer_down = None;
            }
            AppEvent::Document(blocks) => {
                self.renderer.replace_document(blocks);
                self.loading = false;
                self.pointer_down = None;
                self.last_click = None;
                if let Some(window) = &self.window {
                    window.set_title(&self.title);
                }
            }
        }
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        self.apply_stream_update();
        let title = if self.loading {
            format!("{} (loading document)", self.title)
        } else {
            self.title.clone()
        };
        let attributes = Window::default_attributes()
            .with_title(title)
            .with_inner_size(LogicalSize::new(self.size.0, self.size.1))
            .with_min_inner_size(LogicalSize::new(200, 120));
        #[cfg(target_os = "linux")]
        let attributes = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            attributes.with_name("quidoc", "quidoc")
        };
        let show = || -> Result<_, Box<dyn std::error::Error>> {
            let window = Rc::new(event_loop.create_window(attributes)?);
            profile::mark("window");
            let context = Context::new(window.clone())?;
            let surface = Surface::new(&context, window.clone())?;
            profile::mark("surface");
            Ok((window, surface))
        };
        match show() {
            Ok((window, surface)) => {
                if let Some(document) = self.initial_document.take() {
                    let blocks = document.join().expect("document parser panicked");
                    self.renderer.replace_document(blocks);
                    profile::mark("initial_document");
                }
                window.request_redraw();
                self.window = Some(window);
                self.surface = Some(surface);
            }
            Err(e) => {
                self.error = Some(format!("cannot open native window: {e}"));
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(window) = self.window.as_ref().filter(|w| w.id() == id).cloned() else {
            return;
        };
        let redraw = match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
                false
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => true,
            WindowEvent::RedrawRequested => {
                self.apply_stream_update();
                let size = window.inner_size();
                let (Some(width), Some(height)) =
                    (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
                else {
                    return;
                };
                self.renderer
                    .resize(size.width, size.height, window.scale_factor() as f32);
                let surface = self.surface.as_mut().expect("window has a surface");
                let mut working = false;
                let result = (|| {
                    surface.resize(width, height)?;
                    let mut buffer = surface.buffer_mut()?;
                    if !self.first_frame && !self.stream_waiting {
                        profile::mark("draw_start");
                    }
                    working = self.renderer.draw(&mut buffer);
                    if !self.first_frame && !self.stream_waiting {
                        profile::mark("draw_end");
                    }
                    window.pre_present_notify();
                    buffer.present()
                })();
                if let Err(error) = result {
                    self.error = Some(format!("could not present the document: {error}"));
                    event_loop.exit();
                } else {
                    if !self.first_frame && !self.stream_waiting {
                        self.first_frame = true;
                        profile::mark("present");
                        if env::var_os("QUIDOC_TRACE").is_some() {
                            eprintln!("quidoc: submitted first document frame");
                        }
                        self.stream_changed = false;
                    } else if std::mem::take(&mut self.stream_changed)
                        && env::var_os("QUIDOC_TRACE").is_some()
                    {
                        eprintln!("quidoc: submitted stream update");
                    }
                    if working {
                        window.request_redraw();
                    }
                    self.finish_document_in_background();
                    if let Some((mut db, locale)) = self.renderer.fallback_job() {
                        let proxy = self.proxy.clone();
                        std::thread::spawn(move || {
                            db.load_system_fonts();
                            let _ = proxy.send_event(AppEvent::Fallback(db, locale));
                        });
                    }
                    if !self.loading {
                        self.queue_images();
                    }
                }
                false
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let y = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y * 55. * window.scale_factor() as f32,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32,
                };
                self.renderer.scroll_by(-y);
                true
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = (position.x as f32, position.y as f32);
                self.cursor = Some(p);
                if let Some(down) = &mut self.pointer_down {
                    if (p.0 - down.coordinates.0).hypot(p.1 - down.coordinates.1)
                        > 4. * window.scale_factor() as f32
                    {
                        down.moved = true;
                    }
                    if down.moved
                        && !down.double
                        && let (Some(start), Some(end)) =
                            (down.anchor, self.renderer.selection_point(p.0, p.1))
                    {
                        self.renderer.select_between(start, end);
                        window.set_cursor(CursorIcon::Text);
                        return window.request_redraw();
                    }
                }
                window.set_cursor(if self.renderer.link_at(p.0, p.1).is_some() {
                    CursorIcon::Pointer
                } else if self.renderer.want_text_cursor(p.0, p.1) {
                    CursorIcon::Text
                } else {
                    CursorIcon::Default
                });
                false
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor = None;
                false
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let Some(p) = self.cursor else {
                    return;
                };
                if self.renderer.over_search(p.1) {
                    return;
                }
                let now = Instant::now();
                let double = self.last_click.take().is_some_and(|(time, origin)| {
                    now.duration_since(time) < Duration::from_millis(450)
                        && (p.0 - origin.0).hypot(p.1 - origin.1)
                            < 5. * window.scale_factor() as f32
                });
                let anchor = self.renderer.selection_point(p.0, p.1);
                if double && let Some(at) = anchor {
                    self.renderer.select_word(at);
                } else {
                    self.renderer.clear_selection();
                }
                self.pointer_down = Some(PointerDown {
                    coordinates: p,
                    anchor,
                    link: self.renderer.link_at(p.0, p.1),
                    moved: false,
                    double,
                });
                true
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                let Some(down) = self.pointer_down.take() else {
                    return;
                };
                if down.moved || down.double || self.loading {
                    return;
                }
                let Some((x, y)) = self.cursor else {
                    return;
                };
                if self.renderer.over_search(y) {
                    return;
                }
                self.last_click = Some((Instant::now(), (x, y)));
                let Some(target) = down
                    .link
                    .filter(|link| self.renderer.link_at(x, y).as_ref() == Some(link))
                else {
                    return;
                };
                if let Some(anchor) = target.strip_prefix('#') {
                    if let Ok(anchor) = percent_encoding::percent_decode_str(anchor).decode_utf8() {
                        self.renderer.anchor(&anchor);
                    }
                    true
                } else {
                    if let Err(e) = open::that_detached(&*target) {
                        eprintln!("quidoc: cannot open link: {e}");
                    }
                    false
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                self.modifiers = m.state();
                false
            }
            WindowEvent::Ime(Ime::Commit(text)) if self.renderer.search.open => {
                self.renderer.search_edit(Some(&text));
                true
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state == ElementState::Pressed => {
                let key = event.logical_key.as_ref();
                let ctrl = self.modifiers.control_key();
                let find = (ctrl && matches!(key, Key::Character("f" | "F")))
                    || (!self.renderer.search.open && !ctrl && matches!(key, Key::Character("/")));
                if find {
                    self.renderer.search.open = true;
                    self.pointer_down = None;
                    window.set_ime_allowed(true);
                    window.request_redraw();
                    return;
                }
                if self.renderer.search.open {
                    match key {
                        Key::Named(NamedKey::Escape) => {
                            self.renderer.search_close();
                            window.set_ime_allowed(false);
                        }
                        Key::Named(NamedKey::Enter) if !self.loading => {
                            if let Some(job) = self.renderer.search_next(self.modifiers.shift_key())
                            {
                                self.queue_pattern(job);
                            }
                        }
                        Key::Character("r" | "R") if ctrl => self.renderer.toggle_search_pattern(),
                        Key::Named(NamedKey::Backspace) => self.renderer.search_edit(None),
                        _ if !ctrl && let Some(text) = event.text.as_deref() => {
                            self.renderer.search_edit(Some(text))
                        }
                        _ => return,
                    }
                    window.request_redraw();
                    return;
                }
                let step = 40. * window.scale_factor() as f32;
                let page = self.renderer.viewport() * 0.86;
                if self.modifiers.control_key() {
                    let half = self.renderer.viewport() * 0.5;
                    match event.logical_key.as_ref() {
                        Key::Character("d" | "D") => self.renderer.scroll_by(half),
                        Key::Character("u" | "U") => self.renderer.scroll_by(-half),
                        Key::Character("c" | "C") => {
                            if let Some(text) = self.renderer.selected_text()
                                && let Err(e) = clipboard::copy(text)
                            {
                                eprintln!("quidoc: cannot copy selection: {e}");
                            }
                        }
                        _ => return,
                    }
                    window.request_redraw();
                    return;
                }
                match event.logical_key.as_ref() {
                    Key::Named(NamedKey::Escape) | Key::Character("q") => {
                        event_loop.exit();
                        false
                    }
                    Key::Named(NamedKey::ArrowDown) | Key::Character("j") => {
                        self.renderer.scroll_by(step);
                        true
                    }
                    Key::Named(NamedKey::ArrowUp) | Key::Character("k") => {
                        self.renderer.scroll_by(-step);
                        true
                    }
                    Key::Named(NamedKey::PageDown) => {
                        self.renderer.scroll_by(page);
                        true
                    }
                    Key::Named(NamedKey::PageUp) => {
                        self.renderer.scroll_by(-page);
                        true
                    }
                    Key::Named(NamedKey::Space) => {
                        self.renderer.scroll_by(if self.modifiers.shift_key() {
                            -page
                        } else {
                            page
                        });
                        true
                    }
                    Key::Named(NamedKey::Home) => {
                        self.renderer.top();
                        true
                    }
                    Key::Named(NamedKey::End) => {
                        if self.stream_live {
                            self.renderer.follow_stream(true);
                        } else {
                            self.renderer.end();
                        }
                        true
                    }
                    Key::Character("+" | "=") => {
                        self.renderer.zoom(1.12, window.scale_factor() as f32);
                        true
                    }
                    Key::Character("-" | "_") => {
                        self.renderer.zoom(1. / 1.12, window.scale_factor() as f32);
                        true
                    }
                    Key::Character("0") => {
                        self.renderer.zoom(0., window.scale_factor() as f32);
                        true
                    }
                    _ => false,
                }
            }
            _ => false,
        };
        if redraw {
            window.request_redraw();
        }
    }
}

fn run() -> Result<(), String> {
    let args = match cli(env::args_os().skip(1))? {
        Action::Help => {
            println!("{HELP}");
            return Ok(());
        }
        Action::Version => {
            println!("quidoc {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Action::Show(args) => args,
    };
    profile::mark("cli");
    let stdin = args.path.as_deref().is_none_or(|p| p.as_os_str() == "-");
    if args.path.is_none() && io::stdin().is_terminal() {
        return Err("pipe text into quidoc or pass a file; see --help".into());
    }
    let streaming = stdin && !stream::stdin_is_file();
    let (input, title) = if streaming {
        (String::new(), "quidoc".into())
    } else {
        read_input(&args)?
    };
    profile::mark("input");
    let config = Config::load(args.config.as_deref())?;
    profile::mark("config");
    let size = (config.window.width, config.window.height);
    let image_root = if args.local_images.unwrap_or(config.local_images) {
        let base = args
            .path
            .as_deref()
            .filter(|p| p.as_os_str() != "-")
            .and_then(|p| p.parent())
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        Some(base.to_owned())
    } else {
        None
    };
    let web = args.web_images || config.web_images;
    let local = image_root.is_some();
    let mut initial_document = None;
    let (blocks, full_document) = if streaming {
        (Vec::new(), None)
    } else if input.len() >= PREVIEW_FROM {
        let mut end = 8192;
        while !input.is_char_boundary(end) {
            end -= 1;
        }
        let candidate = &input[..end];
        let end = candidate
            .rfind("\n\n")
            .filter(|&i| i >= 4096)
            .map_or(end, |i| i + 2);
        let end = document::grapheme_cut(&input, end);
        let blocks = document::parse(&input[..end], args.format, false, false);
        (blocks, Some((input, args.format, local, web)))
    } else if input.len() >= PARALLEL_PARSE_FROM && args.format != Format::Plain {
        // Overlap parsing with the native window's initial configure round trip.
        // Join before the first paint so these documents still open in one frame.
        let format = args.format;
        initial_document = Some(std::thread::spawn(move || {
            profile::mark("initial_parse_start");
            let blocks = document::parse(&input, format, local, web);
            profile::mark("initial_parse_end");
            blocks
        }));
        (Vec::new(), None)
    } else {
        (document::parse(&input, args.format, local, web), None)
    };
    profile::mark("parse");
    let renderer = Renderer::new(config, args.format, blocks)?;
    profile::mark("renderer");
    let event_loop = EventLoop::<AppEvent>::with_user_event()
        .build()
        .map_err(|e| format!("could not initialize the display: {e}"))?;
    profile::mark("event_loop");
    let proxy = event_loop.create_proxy();
    let stream_update = streaming.then(|| {
        let slot = Arc::new(Mutex::new(None::<stream::Update>));
        let pending = slot.clone();
        let proxy = proxy.clone();
        stream::start(args.format, local, web, move |mut update| {
            let mut slot = pending.lock().unwrap();
            let wake = slot.is_none();
            if update.blocks.is_none()
                && let Some(previous) = slot.as_mut()
            {
                update.blocks = previous.blocks.take();
            }
            *slot = Some(update);
            drop(slot);
            !wake || proxy.send_event(AppEvent::Stream).is_ok()
        });
        slot
    });
    let mut app = Viewer {
        title,
        window: None,
        surface: None,
        size,
        renderer,
        error: None,
        first_frame: false,
        image_root,
        image_workers: [None, None],
        proxy,
        cursor: None,
        modifiers: ModifiersState::empty(),
        pointer_down: None,
        loading: full_document.is_some(),
        stream_update,
        stream_live: streaming,
        stream_waiting: streaming,
        stream_changed: false,
        initial_document,
        full_document,
        last_click: None,
        search_worker: None,
    };
    event_loop.run_app(&mut app).map_err(|e| e.to_string())?;
    match app.error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn main() -> ExitCode {
    profile::init();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("quidoc: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(list: &[&str]) -> Result<Action, String> {
        cli(list.iter().map(OsString::from))
    }

    #[test]
    fn input_decodes_utf8_and_utf16_without_leaking_the_bom() {
        assert_eq!(decode_input(b"hello".to_vec()), "hello");
        assert_eq!(decode_input(b"\xef\xbb\xbfhello".to_vec()), "hello");
        assert_eq!(decode_input(b"a\xffb".to_vec()), "a�b");
        assert_eq!(decode_input(vec![0xff, 0xfe, b'a', 0, 0]), "a�");
        assert_eq!(decode_input(vec![0xfe, 0xff, 0, b'a']), "a");
    }

    #[test]
    fn local_images_default_on_and_flags_override() {
        assert!(Config::default().local_images);
        let Action::Show(a) = args(&["--no-local-images"]).unwrap() else {
            panic!()
        };
        assert_eq!(a.local_images, Some(false));
        let Action::Show(a) = args(&["--no-local-images", "--local-images"]).unwrap() else {
            panic!()
        };
        assert_eq!(a.local_images, Some(true));
    }

    #[test]
    fn format_and_dash_filename() {
        let Action::Show(a) = args(&["-f", "html", "--", "-doc"]).unwrap() else {
            panic!()
        };
        assert_eq!(a.format, Format::Html);
        assert_eq!(a.path, Some("-doc".into()));
        let Action::Show(a) = args(&["--format=plain", "-"]).unwrap() else {
            panic!()
        };
        assert_eq!(a.format, Format::Plain);
        assert!(args(&["-f", "nope"]).is_err());
        assert!(args(&["a", "b"]).is_err());
    }
}
