#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use deformer::{
    ALL_DEVICES, DEFAULT_BATCH_SIZE, Format, Job, MAX_BATCH_SIZE, MODELS, Message, Progress, STEMS,
    cuda_devices, prepare_cuda_on,
};
use eframe::egui::{self, Button, Color32 as Color, Frame, RichText as Text, Stroke, Ui, vec2};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;

struct Palette {
    bg: Color,
    card: Color,
    border: Color,
    muted: Color,
    mint: Color,
    ink: Color,
    error: Color,
    tint: Color,
    edge: Color,
}
impl Palette {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                bg: Color::from_rgb(15, 18, 25),
                card: Color::from_rgb(25, 30, 40),
                border: Color::from_rgb(48, 56, 71),
                muted: Color::from_rgb(159, 172, 194),
                mint: Color::from_rgb(108, 232, 199),
                ink: Color::from_rgb(232, 238, 248),
                error: Color::from_rgb(255, 148, 143),
                tint: Color::from_rgb(30, 53, 55),
                edge: Color::from_rgb(47, 93, 88),
            }
        } else {
            Self {
                bg: Color::from_rgb(244, 247, 250),
                card: Color::from_rgb(255, 255, 255),
                border: Color::from_rgb(221, 229, 237),
                muted: Color::from_rgb(72, 89, 109),
                mint: Color::from_rgb(0, 107, 91),
                ink: Color::from_rgb(23, 36, 51),
                error: Color::from_rgb(176, 37, 42),
                tint: Color::from_rgb(225, 246, 240),
                edge: Color::from_rgb(147, 203, 190),
            }
        }
    }
}

const LABELS: [(&str, &str); 12] = [
    ("Drums", "Ударные"),
    ("Bass", "Бас"),
    ("Vocals", "Вокал"),
    ("Piano", "Фортепиано"),
    ("Acoustic guitar", "Акуст. гитара"),
    ("Electric guitar", "Электрогитара"),
    ("Winds", "Духовые"),
    ("Pitched percussion", "Тон. перкуссия"),
    ("Keys", "Клавишные"),
    ("Sitar", "Ситар"),
    ("Effects", "Эффекты"),
    ("Strings", "Струнные"),
];
const NAMES: [&str; 4] = [
    "DeFormer-S – Fast",
    "DeFormer-M – Best overall quality",
    "DeFormer Paper – Original research model",
    "DeFormer Paper + Adv – Adversarial research model",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Language {
    English,
    Russian,
}

impl Language {
    fn text<'a>(self, english: &'a str, russian: &'a str) -> &'a str {
        match self {
            Self::English => english,
            Self::Russian => russian,
        }
    }

    fn message(self, message: &Message) -> &str {
        self.text(
            &message.english,
            message.russian.as_deref().unwrap_or(&message.english),
        )
    }

    fn path() -> Option<PathBuf> {
        #[cfg(windows)]
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        #[cfg(target_os = "linux")]
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")));
        Some(
            base.filter(|p| p.is_absolute())?
                .join("DeFormer")
                .join("language"),
        )
    }

    #[cfg(test)]
    fn load(path: &Path) -> Option<Self> {
        match std::fs::read_to_string(path).ok()?.trim() {
            "en" => Some(Self::English),
            "ru" => Some(Self::Russian),
            _ => None,
        }
    }

    fn save(self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, self.text("en", "ru"))
    }
}

fn error_message(error: anyhow::Error) -> Message {
    let english = format!("{error:#}");
    // Keep diagnostics from the driver or OS in both languages.
    let russian = error.downcast_ref::<Message>().and_then(|message| {
        let detail = english.strip_prefix(&message.english)?;
        Some(format!("{}{detail}", message.russian.as_deref()?))
    });
    Message { english, russian }
}

fn check_output(job: &Job) -> std::io::Result<()> {
    use std::io::Write;
    fn probe(dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(b"test")?;
        file.flush()?;
        file.close()
    }
    probe(&job.out)?;
    for input in &job.inputs {
        if let Some(name) = input.file_stem() {
            let dir = job.out.join(name);
            if dir.try_exists()? {
                probe(&dir)?;
            } else {
                // Check subdirectory creation without leaving empty track folders.
                tempfile::tempdir_in(&job.out)?.close()?;
            }
        }
    }
    Ok(())
}

fn load_model(file: &Path) -> PathBuf {
    std::fs::read_to_string(file)
        .ok()
        .map(|s| PathBuf::from(s.trim_end()))
        .filter(|p| MODELS.iter().any(|(id, _, _)| p == Path::new(id)) || p.is_absolute())
        .unwrap_or_else(|| "m".into())
}

fn load_format(file: &Path) -> Format {
    match std::fs::read_to_string(file).unwrap_or_default().trim() {
        "flac" => Format::Flac,
        "opus" => Format::Opus,
        _ => Format::Wav,
    }
}

fn load_folder(file: &Path) -> PathBuf {
    std::fs::read_to_string(file)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::path::absolute("separated").unwrap_or_else(|_| "separated".into()))
}

fn save_choice(file: &Path, value: &Path) -> std::io::Result<()> {
    use std::io::Write;
    if value.as_os_str().to_string_lossy().trim().is_empty() {
        return Ok(());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(file.parent().unwrap())?;
    tmp.write_all(value.to_string_lossy().as_bytes())?;
    tmp.persist(file)?;
    Ok(())
}

fn track_label(track: deformer::TrackTime, lang: Language, first_seconds: Option<u64>) -> String {
    let elapsed = track
        .finished
        .unwrap_or_else(std::time::Instant::now)
        .duration_since(track.started);
    // Include setup in the first displayed time, but estimate from inference alone.
    let secs = first_seconds.unwrap_or_else(|| elapsed.as_secs());
    let mut label = format!(
        "{} {:02}:{:02}",
        lang.text("Elapsed", "Прошло"),
        secs / 60,
        secs % 60
    );
    if track.finished.is_none() && track.fraction >= 0.10 {
        let f = f64::from(track.fraction);
        let eta = if f >= 1. {
            lang.text("Saving…", "Сохранение…").to_owned()
        } else {
            let minutes = elapsed.as_secs_f64() * (1. - f) / f / 60.;
            let value = if minutes < 0.1 {
                "<0.1".to_owned()
            } else {
                format!("{minutes:.1}")
            };
            format!(
                "{} {value} {}",
                lang.text("ETA", "Осталось"),
                lang.text("min", "мин")
            )
        };
        label.push_str(&format!("     ·     {eta}"));
    }
    label
}

#[cfg(not(test))]
fn sessions_dir() -> PathBuf {
    std::env::current_exe()
        .expect("GUI location")
        .with_file_name("Comparisons")
}
fn open_player(session: Option<&Path>) -> std::io::Result<()> {
    let exe = std::env::current_exe()?
        .with_file_name("Playback")
        .join("ComparisonPlayer.exe");
    let mut command = std::process::Command::new(exe);
    if let Some(path) = session {
        command.arg(path);
    }
    command.spawn()?;
    Ok(())
}

enum Event {
    Comparison(PathBuf),
    FolderError,
    Devices(Vec<(usize, String)>, usize),
    Progress(Progress),
    Done(Result<(), Message>),
}

struct App {
    language: Language,
    job: Job,
    devices: Vec<(usize, String)>,
    selected: [bool; 12],
    worker: Option<mpsc::Receiver<Event>>,
    preparing: bool,
    cancel: Arc<AtomicBool>,
    status: Message,
    fraction: f32,
    track: Option<deformer::TrackTime>,
    folder_alert: bool,
    opening: Option<mpsc::Receiver<std::io::Result<()>>>,
    comparison: Option<PathBuf>,
    folder_changed: Option<std::time::Instant>,
    batch_start: Option<std::time::Instant>,
    batch_elapsed: Option<std::time::Duration>,
    finished_count: usize,
    error: bool,
    completed: bool,
}

impl App {
    fn new(ctx: &egui::Context, language: Language) -> Self {
        ctx.all_styles_mut(|s| {
            let visuals = &mut s.visuals;
            let c = Palette::new(visuals.dark_mode);
            visuals.override_text_color = Some(c.ink);
            visuals.panel_fill = c.bg;
            visuals.window_fill = c.card;
            visuals.extreme_bg_color = c.bg;
            visuals.widgets.inactive.bg_fill = c.border;
            visuals.widgets.inactive.weak_bg_fill = c.border;
            let hover = if visuals.dark_mode {
                Color::from_rgb(60, 73, 91)
            } else {
                Color::from_rgb(210, 227, 233)
            };
            visuals.widgets.hovered.bg_fill = hover;
            visuals.widgets.hovered.weak_bg_fill = hover;
            visuals.selection.bg_fill = if visuals.dark_mode {
                Color::from_rgb(34, 80, 74)
            } else {
                Color::from_rgb(182, 232, 220)
            };
            visuals.selection.stroke.color = c.mint;
            visuals.hyperlink_color = c.mint;
            s.spacing.item_spacing = vec2(10., 8.);
            s.spacing.interact_size.y = 28.;
            s.spacing.button_padding = vec2(10., 6.);
            for font in s.text_styles.values_mut() {
                font.size = 15.;
            }
        });
        Self {
            language,
            devices: Vec::new(),
            job: Job {
                device: ALL_DEVICES,
                inputs: vec![],
                ckpt: load_model(Path::new("model-choice.txt")),
                out: load_folder(Path::new("output-folder.txt")),
                stems: vec![],
                exclude: vec![],
                format: load_format(Path::new("format-choice.txt")),
                batch_size: DEFAULT_BATCH_SIZE,
                overlap: 0.5,
                overwrite: false,
            },
            selected: [true; 12],
            worker: None,
            preparing: false,
            cancel: Arc::default(),
            status: Message::default(),
            fraction: 0.,
            track: None,
            folder_alert: false,
            opening: None,
            comparison: None,
            folder_changed: None,
            batch_start: None,
            batch_elapsed: None,
            finished_count: 0,
            error: false,
            completed: false,
        }
    }

    fn prepare(&mut self, ctx: &egui::Context) {
        self.preparing = true;
        self.start(ctx.clone());
    }

    fn start(&mut self, ctx: egui::Context) {
        self.batch_start = (!self.preparing).then(std::time::Instant::now);
        self.batch_elapsed = None;
        self.comparison = None;
        self.finished_count = 0;
        let job = if self.preparing {
            None
        } else {
            self.job.stems = STEMS
                .iter()
                .zip(self.selected)
                .filter(|(_, on)| *on)
                .map(|(&s, _)| s.to_owned())
                .collect();
            Some(self.job.clone())
        };
        let (tx, rx) = mpsc::channel();
        self.worker = Some(rx);
        self.cancel = Arc::default();
        let cancel = self.cancel.clone();
        self.status = Message::new("Preparing…", "Подготовка…");
        self.fraction = 0.;
        self.track = None;
        self.folder_alert = false;
        self.error = false;
        self.completed = false;
        let selected = self.job.device;
        thread::spawn(move || {
            let report = |p| {
                let _ = tx.send(Event::Progress(p));
                ctx.request_repaint();
            };
            let result = match job {
                Some(job) => match check_output(&job) {
                    Ok(()) => {
                        #[cfg(test)]
                        let sessions = job.out.join("Comparisons");
                        #[cfg(not(test))]
                        let sessions = sessions_dir();
                        job.separate_live(&cancel,report,&sessions,|path| {
                            let _ = tx.send(Event::Comparison(path.to_owned()));
                            ctx.request_repaint();
                        }).map(|_| ())
                    },
                    Err(err) => {
                        let _ = tx.send(Event::FolderError);
                        let path = job.out.display();
                        Err(anyhow::Error::msg(Message::new(
                            format!("Cannot write to the output folder or its track subfolders. Choose another folder or check permissions.\n{path}\n{err}"),
                            format!("Нет доступа для записи. Выберите другую папку или проверьте права.\n{path}\n{err}"),
                        )))
                    }
                },
                None => cuda_devices().and_then(|mut devices| {
                    let index = devices
                        .iter()
                        .find(|(i, _)| *i == selected)
                        .or_else(|| devices.first())
                        .map_or(selected, |d| d.0);
                    if devices.is_empty() {
                        return Err(anyhow::anyhow!("No compatible CUDA devices found"));
                    }
                    let choice = if selected == ALL_DEVICES { ALL_DEVICES } else { index };
                    let unit = if devices.len() == 1 { "GPU" } else { "GPUs" };
                    devices.insert(0, (ALL_DEVICES, format!("ALL · {} {unit}", devices.len())));
                    let _ = tx.send(Event::Devices(devices, choice));
                    prepare_cuda_on(index, &cancel, report)
                }),
            }
            .map_err(error_message);
            let _ = tx.send(Event::Done(result));
            ctx.request_repaint();
        });
    }

    fn update_progress(&mut self, ctx: &egui::Context) {
        while let Some(rx) = &self.worker {
            match rx.try_recv() {
                Ok(Event::Devices(devices, index)) => {
                    self.devices = devices;
                    self.job.device = index;
                }
                Ok(Event::Comparison(path)) => {
                    self.finished_count += 1;
                    self.comparison = Some(path);
                }
                Ok(Event::FolderError) => self.folder_alert = true,
                Ok(Event::Progress(p)) => {
                    self.track = p.track;
                    self.status = p.message;
                    self.fraction = if self.preparing || p.track.is_some() {
                        p.fraction
                    } else {
                        0.
                    };
                }
                Ok(Event::Done(result)) => {
                    self.batch_elapsed = self.batch_start.map(|start| start.elapsed());
                    self.worker = None;
                    if result.is_err() {
                        self.track = None;
                    }
                    self.completed = result.is_ok() && !self.preparing;
                    match result {
                        Ok(()) if self.preparing => {
                            self.preparing = false;
                            self.status = Message::default();
                            self.fraction = 0.;
                        }
                        Ok(()) => {
                            self.status =
                                Message::new("Done. Files saved.", "Готово. Файлы сохранены")
                        }
                        Err(_) if self.cancel.load(Ordering::Relaxed) => {
                            self.status = if self.preparing {
                                Message::new("CUDA setup stopped", "Установка CUDA остановлена")
                            } else {
                                Message::new("Processing stopped", "Обработка остановлена")
                            }
                        }
                        Err(e) => {
                            self.status = e;
                            self.error = true;
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.status = Message::new(
                        "Processing failed. Check the model file and available GPU memory.",
                        "Ошибка вычисления. Проверьте файл модели и доступную память.",
                    );
                    self.error = true;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(300));
                    break;
                }
            }
        }
    }

    fn add_files(&mut self, files: Vec<PathBuf>) {
        for file in files {
            if !self.job.inputs.contains(&file) {
                self.comparison = None;
                self.job.inputs.push(file);
            }
        }
        self.completed = false;
        if !self.preparing {
            self.status = Message::default();
        }
    }

    fn inputs(&mut self, ui: &mut Ui) {
        let c = Palette::new(ui.visuals().dark_mode);
        let lang = self.language;
        let empty = self.job.inputs.is_empty();
        let title = if empty {
            lang.text("Drop audio files here", "Перетащите музыку сюда")
                .into()
        } else {
            format!(
                "{} · {}",
                lang.text("Input files", "Файлы для обработки"),
                self.job.inputs.len()
            )
        };
        let details = if empty {
            "WAV, FLAC, MP3, OGG, M4A".into()
        } else {
            self.job
                .inputs
                .iter()
                .filter_map(|p| p.file_name())
                .map(|s| s.to_string_lossy())
                .collect::<Vec<_>>()
                .join("   /   ")
        };
        let hover = ui.input(|i| !i.raw.hovered_files.is_empty());
        panel(&c)
            .stroke(Stroke::new(1_f32, if hover { c.mint } else { c.border }))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width() - if empty { 163. } else { 262. });
                        ui.label(Text::new(title).size(18.).strong());
                        ui.add(
                            egui::Label::new(Text::new(&details).size(14.).color(c.muted))
                                .truncate(),
                        )
                        .on_hover_text(&details);
                    });
                    if !empty && ui.button(lang.text("Clear", "Очистить")).clicked() {
                        self.job.inputs.clear();
                        self.comparison = None;
                        if !self.preparing {
                            self.status = Message::default();
                        }
                        self.completed = false;
                    }
                    if ui
                        .add_sized(
                            [144., 38.],
                            Button::new(
                                Text::new(if empty {
                                    lang.text("+  Choose files", "+  Выбрать файлы")
                                } else {
                                    lang.text("+  Add files", "+  Добавить")
                                })
                                .color(c.mint),
                            ),
                        )
                        .clicked()
                        && let Some(files) = rfd::FileDialog::new()
                            .set_title(lang.text("Choose audio files", "Выберите аудиофайлы"))
                            .add_filter(
                                lang.text("Audio", "Аудио"),
                                &["wav", "flac", "mp3", "ogg", "m4a", "aac"],
                            )
                            .pick_files()
                    {
                        self.add_files(files);
                    }
                });
            });
    }

    fn settings(&mut self, ui: &mut Ui, busy: bool) {
        let c = Palette::new(ui.visuals().dark_mode);
        let lang = self.language;
        ui.spacing_mut().item_spacing.y = 4.;
        heading(ui, lang.text("Settings", "Параметры"));
        ui.add_space(3.);
        ui.add_enabled_ui(!busy, |ui| {
            caption(ui, lang.text("Model", "Модель"));
            let model = MODELS
                .iter()
                .position(|(id, _, _)| self.job.ckpt == Path::new(id));
            let current = model
                .map(|i| NAMES[i])
                .unwrap_or_else(|| {
                    self.job
                        .ckpt
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(lang.text("File", "Файл"))
                })
                .to_owned();
            ui.horizontal(|ui| {
                let label = lang.text("Custom file…", "Свой файл…");
                let button_width = egui::WidgetText::from(label)
                    .into_galley(
                        ui,
                        Some(egui::TextWrapMode::Extend),
                        f32::INFINITY,
                        egui::TextStyle::Button,
                    )
                    .size()
                    .x
                    + 2. * ui.spacing().button_padding.x;
                let field_width =
                    (ui.available_width() - button_width.ceil() - ui.spacing().item_spacing.x - 2.)
                        .max(80.);
                // ComboBox width is a minimum. Its parent bounds determine truncation.
                ui.scope(|ui| {
                    ui.set_width(field_width);
                    egui::ComboBox::from_id_salt("model")
                        .width(field_width)
                        .truncate()
                        .selected_text(&current)
                        .show_ui(ui, |ui| {
                            for (i, (id, _, _)) in MODELS.iter().enumerate() {
                                ui.selectable_value(
                                    &mut self.job.ckpt,
                                    PathBuf::from(id),
                                    NAMES[i],
                                );
                            }
                        });
                });
                if ui
                    .button(label)
                    .on_hover_text(
                        lang.text("Open a local .pt model", "Открыть локальную модель .pt"),
                    )
                    .clicked()
                    && let Some(pt) = rfd::FileDialog::new()
                        .set_title(lang.text("Open a DeFormer model", "Открыть модель DeFormer"))
                        .add_filter("DeFormer", &["pt"])
                        .pick_file()
                {
                    self.job.ckpt = pt;
                }
            });
            let hint = if let Some(i) = model {
                if Path::new("models").join(MODELS[i].1).is_file() {
                    lang.text("Model available locally", "Модель на диске")
                        .into()
                } else {
                    let size = [184, 610, 623, 623][i];
                    match lang {
                        Language::English => format!("Downloads {size} MB on first use"),
                        Language::Russian => format!("При первом запуске загрузится {size} МБ"),
                    }
                }
            } else {
                self.job.ckpt.display().to_string()
            };
            ui.add(egui::Label::new(Text::new(&hint).color(c.muted).size(13.)).truncate())
                .on_hover_text(&hint);
            ui.add_space(9.);
            caption(ui, lang.text("CUDA device", "Устройство CUDA"));
            let selected = self
                .devices
                .iter()
                .find(|d| d.0 == self.job.device)
                .map_or("—", |d| d.1.as_str());
            egui::ComboBox::from_id_salt("cuda_device")
                .truncate()
                .width(ui.available_width())
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    for (index, label) in &self.devices {
                        ui.selectable_value(&mut self.job.device, *index, label);
                    }
                });
            ui.add_space(9.);
            caption(ui, lang.text("Format", "Формат"));
            let wav = lang.text("WAV · 32-bit", "WAV · 32 бит");
            let flac = lang.text("FLAC · 24-bit", "FLAC · 24 бит");
            let opus = lang.text("Opus · 160 kbps", "Opus · 160 кбит/с");
            egui::ComboBox::from_id_salt("format")
                .width(ui.available_width())
                .selected_text(match self.job.format {
                    Format::Wav => wav,
                    Format::Flac => flac,
                    Format::Opus => opus,
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.job.format, Format::Wav, wav);
                    ui.selectable_value(&mut self.job.format, Format::Flac, flac);
                    ui.selectable_value(&mut self.job.format, Format::Opus, opus);
                });
            ui.add_space(9.);
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            ui.spacing_mut().interact_size.y = 18.;
            caption(ui, lang.text("Output folder", "Папка для сохранения"));
            ui.spacing_mut().button_padding = vec2(0., 0.);
            ui.spacing_mut().interact_size = vec2(20., 18.);
            let folder = ui.add_enabled(
                !self.job.out.as_os_str().to_string_lossy().trim().is_empty(),
                Button::new("")
                    .small()
                    .min_size(vec2(20., 18.))
                    .frame(false),
            );
            let title = lang.text("Open output folder", "Открыть папку результата");
            folder.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, folder.enabled(), title)
            });
            let folder = folder.on_hover_cursor(egui::CursorIcon::PointingHand);
            let pressed = folder.is_pointer_button_down_on() || self.opening.is_some();
            if folder.enabled() && (pressed || folder.hovered() || folder.has_focus()) {
                let alpha = if pressed { 190 } else { 140 };
                ui.painter().rect_filled(
                    folder.rect.expand(1.),
                    4.,
                    Color::from_black_alpha(alpha),
                );
            }
            paint_folder(
                ui,
                folder.rect.center() + vec2(0., if pressed { 1. } else { 0. }),
                folder.enabled(),
            );
            if folder
                .on_hover_text(format!("{title}\n{}", self.job.out.display()))
                .clicked()
                && self.opening.is_none()
            {
                let (tx, rx) = mpsc::channel();
                self.opening = Some(rx);
                let path = self.job.out.clone();
                let ctx = ui.ctx().clone();
                ctx.request_repaint();
                thread::spawn(move || {
                    let _ = tx.send(open_output(&path));
                    ctx.request_repaint();
                });
            }
        });
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                let mut path = self.job.out.to_string_lossy().into_owned();
                let field = egui::TextEdit::singleline(&mut path)
                    .id_salt("output_path")
                    .desired_width(ui.available_width() - 108.);
                if ui.add(field).changed() {
                    self.job.out = PathBuf::from(path);
                    self.completed = false;
                }
                if ui.button(lang.text("Browse…", "Выбрать…")).clicked()
                    && let Some(folder) = rfd::FileDialog::new()
                        .set_title(
                            lang.text("Choose an output folder", "Выберите папку для сохранения"),
                        )
                        .pick_folder()
                {
                    self.job.out = folder;
                    self.completed = false;
                }
            });
            ui.label(
                Text::new(lang.text(
                    "Each file gets its own subfolder.",
                    "Для каждого файла создаётся отдельная подпапка.",
                ))
                .size(13.)
                .color(c.muted),
            );
            ui.add_space(6.);
            ui.checkbox(
                &mut self.job.overwrite,
                lang.text("Overwrite existing files", "Заменять существующие файлы"),
            );
            let batch_help = lang.text(
                "Each built-in model uses 4-second windows. Larger batches use more GPU memory. \
             The batch size is reduced automatically when memory is limited.",
                "У встроенных моделей одно окно длится 4 с. Чем больше окон обрабатывается вместе, \
             тем больше нужно видеопамяти. При нехватке памяти размер пакета уменьшается.",
            );
            egui::CollapsingHeader::new(lang.text("Advanced", "Дополнительно"))
                .id_salt("advanced")
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.add_space(9.);
                        caption(ui, lang.text("Overlap", "Перекрытие"));
                        ui.add(
                            egui::DragValue::new(&mut self.job.overlap)
                                .speed(0.01)
                                .range(0.0..=0.99),
                        );
                        ui.add_space(9.);
                        caption(ui, lang.text("Windows per batch", "Окон в пакете"));
                        ui.add(
                            egui::DragValue::new(&mut self.job.batch_size)
                                .range(1..=MAX_BATCH_SIZE),
                        )
                        .on_hover_text(batch_help);
                    });
                });
        });
    }

    fn stems(&mut self, ui: &mut Ui) {
        let c = Palette::new(ui.visuals().dark_mode);
        let lang = self.language;
        let count = self.selected.iter().filter(|&&b| b).count();
        ui.horizontal(|ui| {
            heading(ui, lang.text("Stems", "Дорожки"));
            ui.label(Text::new(format!("{count} / 12")).color(c.muted));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .link(if count == 12 {
                        lang.text("Deselect all", "Снять все")
                    } else {
                        lang.text("Select all", "Выбрать все")
                    })
                    .clicked()
                {
                    self.selected.fill(count != 12);
                }
            });
        });
        ui.add_space(7.);
        let width = (ui.available_width() - 10.) / 2.;
        for row in 0..6 {
            ui.horizontal(|ui| {
                for i in [2 * row, 2 * row + 1] {
                    let on = self.selected[i];
                    let (rect, res) =
                        ui.allocate_exact_size(vec2(width, 42.), egui::Sense::click());
                    if res.clicked() {
                        self.selected[i] = !on;
                        if !self.preparing {
                            self.status = Message::default();
                        }
                        self.completed = false;
                    }
                    let hovered = res.hovered();
                    res.on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(STEMS[i]);
                    let paint = ui.painter();
                    let fill = if on { c.tint } else { c.bg };
                    paint.rect(
                        rect,
                        7,
                        fill,
                        Stroke::new(
                            1_f32,
                            if hovered {
                                c.mint
                            } else if on {
                                c.edge
                            } else {
                                c.border
                            },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    let center = rect.left_center() + vec2(20., 0.);
                    let box_rect = egui::Rect::from_center_size(center, vec2(16., 16.));
                    paint.rect(
                        box_rect,
                        4,
                        if on { c.mint } else { c.bg },
                        Stroke::new(1_f32, if on { c.mint } else { c.muted }),
                        egui::StrokeKind::Inside,
                    );
                    if on {
                        paint.add(egui::Shape::line(
                            vec![
                                center + vec2(-4., 0.),
                                center + vec2(-1., 3.),
                                center + vec2(4., -3.),
                            ],
                            Stroke::new(2_f32, c.bg),
                        ));
                    }
                    let (english, russian) = LABELS[i];
                    paint.text(
                        center + vec2(17., 0.),
                        egui::Align2::LEFT_CENTER,
                        lang.text(english, russian),
                        egui::FontId::proportional(14.5),
                        if on { c.ink } else { c.muted },
                    );
                }
            });
        }
        ui.add_space(4.);
        caption(
            ui,
            lang.text(
                "One output file per selected stem",
                "Отдельный файл для каждой дорожки",
            ),
        );
    }

    fn footer(&mut self, ui: &mut Ui) {
        let c = Palette::new(ui.visuals().dark_mode);
        let lang = self.language;
        let busy = self.worker.is_some();
        let empty_path = self.job.out.as_os_str().to_string_lossy().trim().is_empty();
        let ready = !empty_path && !self.job.inputs.is_empty() && self.selected.iter().any(|&v| v);
        if busy && self.preparing {
            ui.add(
                egui::ProgressBar::new(self.fraction)
                    .desired_height(5.)
                    .fill(c.mint),
            );
        }
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width() - 228.);
                ui.spacing_mut().item_spacing.y = 4.;
                if let Some(start) = self
                    .batch_start
                    .filter(|_| busy || self.completed || self.comparison.is_some())
                {
                    let seconds = self
                        .batch_elapsed
                        .unwrap_or_else(|| start.elapsed())
                        .as_secs();
                    let current = self.track.map_or(0., |t| t.fraction);
                    let details = match self.track {
                        Some(t) => {
                            let first = self.finished_count == 0
                                || (self.finished_count == 1 && t.finished.is_some());
                            track_label(t, lang, first.then_some(seconds))
                        }
                        None if self.finished_count == 0 => format!(
                            "{} {:02}:{:02}",
                            lang.text("Elapsed", "Прошло"),
                            seconds / 60,
                            seconds % 60
                        ),
                        None => String::new(),
                    };
                    ui.label(
                        Text::new(format!(
                            "{}   {:.0}%     {details}",
                            lang.text("Current input", "Текущий файл"),
                            current * 100.
                        ))
                        .strong(),
                    );
                    ui.add(
                        egui::ProgressBar::new(current)
                            .desired_width(ui.available_width())
                            .desired_height(6.)
                            .fill(c.mint),
                    );
                    ui.add_space(4.);
                    ui.label(format!(
                        "{}   {}/{}     {} {:02}:{:02}",
                        lang.text("All jobs", "Все задания"),
                        self.finished_count,
                        self.job.inputs.len(),
                        lang.text("Elapsed", "Прошло"),
                        seconds / 60,
                        seconds % 60
                    ));
                    ui.add(
                        egui::ProgressBar::new(self.fraction)
                            .desired_width(ui.available_width())
                            .desired_height(6.)
                            .fill(Color::from_rgb(99, 151, 219)),
                    );
                }
                let status = if empty_path && !self.preparing && !busy {
                    lang.text("Enter an output folder", "Укажите папку для сохранения")
                } else if !self.status.english.is_empty() {
                    lang.message(&self.status)
                } else if self.job.inputs.is_empty() {
                    lang.text(
                        "Add an audio file to get started",
                        "Добавьте аудиофайл для начала работы",
                    )
                } else if !ready {
                    lang.text("Select at least one stem", "Выберите хотя бы одну дорожку")
                } else {
                    lang.text("Ready to separate", "Всё готово к разделению")
                };
                ui.label(Text::new(status).size(14.).color(if self.error {
                    c.error
                } else {
                    c.muted
                }));
            });
            ui.vertical(|ui| {
                ui.set_width(210.);
                let stopped = self.cancel.load(Ordering::Relaxed);
                let label = if busy {
                    if stopped {
                        lang.text("Stopping…", "Остановка…")
                    } else {
                        lang.text("Stop", "Остановить")
                    }
                } else if self.preparing {
                    lang.text("Retry setup", "Повторить установку")
                } else if self.job.inputs.len() > 1 {
                    lang.text("Separate tracks", "Разделить треки")
                } else {
                    lang.text("Separate track", "Разделить трек")
                };
                let mut action = Button::new(Text::new(label).size(17.).strong().color(if busy {
                    c.ink
                } else {
                    c.bg
                }))
                .corner_radius(9);
                if !busy {
                    action = action.fill(c.mint);
                }
                let enabled = if busy {
                    !stopped
                } else {
                    self.preparing || ready
                };
                if ui
                    .add_enabled_ui(enabled, |ui| ui.add_sized([210., 46.], action))
                    .inner
                    .clicked()
                {
                    if busy {
                        self.cancel.store(true, Ordering::Relaxed);
                    } else {
                        self.start(ui.ctx().clone());
                    }
                }
                if let Some(path) = self.comparison.as_deref()
                    && ui
                        .add_sized(
                            [210., 46.],
                            Button::new(
                                Text::new(
                                    lang.text("Open comparison player", "Открыть проигрыватель"),
                                )
                                .strong()
                                .size(16.)
                                .color(Color::WHITE),
                            )
                            .fill(Color::from_rgb(86, 72, 218))
                            .corner_radius(9),
                        )
                        .clicked()
                    && let Err(err) = open_player(Some(path))
                {
                    self.error = true;
                    self.status = format!("Cannot open comparison player: {err}").into();
                }
            });
        });
    }
}

fn open_output(folder: &Path) -> std::io::Result<()> {
    let path = std::path::absolute(folder)?;
    match std::fs::metadata(&path) {
        Ok(meta) if meta.is_dir() => (),
        Ok(_) => return Err(std::io::Error::other("Output path is not a directory")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::create_dir_all(&path)?,
        Err(e) => return Err(e),
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::{
            System::Com::*,
            UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL},
        };
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: windows_sys::w!("explore"),
            lpFile: wide.as_ptr(),
            nShow: SW_SHOWNORMAL,
            ..Default::default()
        };
        // This worker owns the COM apartment. Keep the path alive until the
        // shell has accepted the request, without blocking the GUI thread.
        unsafe {
            let hr = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            if hr < 0 {
                return Err(std::io::Error::other(format!("COM error {hr:#x}")));
            }
            let result = if ShellExecuteExW(&mut info) == 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            };
            CoUninitialize();
            result
        }
    }
    #[cfg(not(windows))]
    {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        std::process::Command::new(opener).arg(path).spawn()?;
        Ok(())
    }
}

fn paint_folder(ui: &Ui, center: egui::Pos2, enabled: bool) {
    let mut painter = ui.painter().clone();
    painter.set_opacity(if enabled { 1. } else { 0.4 });
    let point = |x, y| center + vec2(x, y) * 0.54;
    let rect = |x, y, w, h| egui::Rect::from_min_size(point(x, y), vec2(w, h) * 0.54);
    let gold = Color::from_rgb(223, 149, 35);
    painter.rect_filled(rect(-14., -10., 12., 7.), 2., gold);
    painter.rect_filled(rect(-14., -7., 26., 18.), 2., gold);
    painter.rect_filled(rect(-12., -5., 22., 7.), 1., Color::WHITE);
    painter.rect_filled(rect(-14., -3., 27., 14.), 2., Color::from_rgb(255, 201, 76));
    let green = if ui.visuals().dark_mode {
        Color::from_rgb(59, 235, 144)
    } else {
        Color::from_rgb(0, 128, 64)
    };
    for stroke in [
        Stroke::new(2.7_f32, Color::from_rgb(25, 49, 43)),
        Stroke::new(1.6_f32, green),
    ] {
        painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
            [
                point(-3., 6.),
                point(-3., -4.),
                point(2., -8.),
                point(13., -8.),
            ],
            false,
            Color::TRANSPARENT,
            stroke,
        ));
        painter.add(egui::Shape::line(
            vec![point(7., -14.), point(14., -8.), point(7., -2.)],
            stroke,
        ));
    }
}

fn caption(ui: &mut Ui, text: &str) {
    let c = Palette::new(ui.visuals().dark_mode);
    ui.label(Text::new(text).size(14.).color(c.muted));
}
fn heading(ui: &mut Ui, text: &str) {
    ui.label(Text::new(text).size(20.).strong());
}
fn panel(c: &Palette) -> Frame {
    Frame::new()
        .fill(c.card)
        .inner_margin(18)
        .corner_radius(13)
        .stroke(Stroke::new(1_f32, c.border))
}

impl App {
    fn draw(&mut self, ctx: &egui::Context) {
        let c = Palette::new(ctx.theme() == egui::Theme::Dark);
        self.update_progress(ctx);
        if let Some(rx) = &self.opening {
            let result = match rx.try_recv() {
                Ok(r) => Some(r),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err(std::io::Error::other("Explorer worker stopped")))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.opening = None;
                if let Err(e) = result {
                    self.status = format!("Cannot open output folder: {e}").into();
                    self.error = true;
                }
            }
        }
        if self.folder_alert && self.worker.is_none() {
            let lang = self.language;
            egui::Modal::new("folder_error".into()).show(ctx, |ui| {
                ui.set_width(410.);
                heading(
                    ui,
                    lang.text("Output folder unavailable", "Папка недоступна"),
                );
                ui.add(egui::Label::new(lang.message(&self.status)).wrap());
                if ui.button("OK").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.folder_alert = false;
                    self.error = false;
                    self.status = Message::default();
                }
            });
        }
        let busy = self.worker.is_some() && !self.preparing;
        if !busy {
            let files = ctx.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|f| f.path.clone())
                    .collect::<Vec<_>>()
            });
            if !files.is_empty() {
                self.add_files(files);
            }
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(c.bg).inner_margin(24))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(vec2(38., 40.), egui::Sense::hover());
                        for (i, h) in [5., 10., 15., 7., 12., 8., 4.].into_iter().enumerate() {
                            let center = rect.left_center() + vec2(3. + i as f32 * 5., 0.);
                            ui.painter().line_segment(
                                [center - vec2(0., h), center + vec2(0., h)],
                                Stroke::new(3_f32, c.mint),
                            );
                        }
                        ui.label(Text::new("DeFormer").strong().size(27.));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_enabled_ui(false, |ui| {
                                ui.selectable_value(
                                    &mut self.language,
                                    Language::Russian,
                                    "Русский",
                                );
                                ui.selectable_value(
                                    &mut self.language,
                                    Language::English,
                                    "English",
                                );
                            });
                            ui.separator();
                            caption(ui, "CUDA ONLY");
                        });
                    });
                    ui.add_space(11.);
                    ui.scope(|ui| {
                        ui.add_enabled_ui(!busy, |ui| self.inputs(ui));
                        ui.add_space(9.);
                        ui.spacing_mut().item_spacing.x = 16.;
                        ui.columns(2, |cols| {
                            for (i, col) in cols.iter_mut().enumerate() {
                                panel(&c).show(col, |ui| {
                                    ui.spacing_mut().item_spacing.x = 10.;
                                    ui.set_min_height(402.);
                                    if i == 0 {
                                        self.settings(ui, busy);
                                    } else {
                                        ui.add_enabled_ui(!busy, |ui| self.stems(ui));
                                    }
                                });
                            }
                        });
                    });
                    ui.add_space(10.);
                    self.footer(ui);
                });
            });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let previous = self.language;
        let old_folder = self.job.out.clone();
        let model = self.job.ckpt.clone();
        let format = self.job.format;
        self.draw(ctx);
        if model != self.job.ckpt
            && let Err(e) = save_choice(Path::new("model-choice.txt"), &self.job.ckpt)
        {
            self.status = format!("Could not save model preference: {e}").into();
            self.error = true;
        }
        if format != self.job.format
            && let Err(e) = save_choice(
                Path::new("format-choice.txt"),
                Path::new(self.job.format.extension()),
            )
        {
            self.status = format!("Could not save format preference: {e}").into();
            self.error = true;
        }
        if self.job.out != old_folder {
            self.folder_changed = Some(std::time::Instant::now());
        }
        if let Some(changed) = self.folder_changed {
            let delay = std::time::Duration::from_millis(450);
            if changed.elapsed() >= delay {
                self.folder_changed = None;
                if let Err(e) = save_choice(Path::new("output-folder.txt"), &self.job.out) {
                    self.status = format!("Could not remember output folder: {e}").into();
                    self.error = true;
                }
            } else {
                ctx.request_repaint_after(delay.saturating_sub(changed.elapsed()));
            }
        }
        if self.language != previous
            && let Some(path) = Language::path()
        {
            let _ = self.language.save(&path);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.folder_changed.is_some() {
            let _ = save_choice(Path::new("output-folder.txt"), &self.job.out);
        }
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[test]
fn player_available_after_first_input() {
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Language::English);
    app.job.inputs = vec!["first.wav".into(), "second.wav".into()];
    let (tx, rx) = mpsc::channel();
    app.worker = Some(rx);
    app.batch_start = Some(std::time::Instant::now());
    for available in [false, true] {
        if available {
            tx.send(Event::Comparison("first.dfcompare".into()))
                .unwrap();
        }
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1020., 800.),
                )),
                ..Default::default()
            },
            |ctx| app.draw(ctx),
        );
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert_eq!(labels.contains(&"Open comparison player"), available);
        assert!(labels.iter().any(|t| t.starts_with("Current input")));
        assert!(
            labels
                .iter()
                .any(|t| t.starts_with("All jobs") && t.contains("Elapsed") && !t.contains("ETA"))
        );
        assert!(labels.contains(&"Stop"));
    }
}

#[test]
fn folder_hover_during_conversion() {
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Language::English);
    let (_tx, rx) = mpsc::channel();
    app.worker = Some(rx);
    let mut draw = |events| {
        ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1020., 800.),
                )),
                ..Default::default()
            },
            |ctx| app.draw(ctx),
        )
    };
    let idle = draw(vec![]);
    let pos = idle
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.fill == Color::from_rgb(255, 201, 76) => {
                Some(r.rect.center())
            }
            _ => None,
        })
        .unwrap();
    let highlight = |frame: &egui::FullOutput, alpha| {
        frame.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Rect(r) if r.rect.contains(pos) && r.fill==Color::from_black_alpha(alpha)))
    };
    assert!(!highlight(&idle, 140));
    assert!(highlight(&draw(vec![egui::Event::PointerMoved(pos)]), 140));
    assert!(highlight(
        &draw(vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default()
        }]),
        190
    ));
}

#[test]
fn action_labels_centered() {
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Language::English);
    app.job.inputs = vec!["one.wav".into(), "two.wav".into()];
    for label in ["Separate tracks", "Stop"] {
        let (_tx, rx) = mpsc::channel();
        if label == "Stop" {
            app.worker = Some(rx);
        }
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1020., 800.),
                )),
                ..Default::default()
            },
            |ctx| app.draw(ctx),
        );
        let center = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap();
        assert!(output.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Rect(r) if (r.rect.width()-210.).abs()<3. && r.rect.center().distance(center)<2.)),"{label} {center:?}");
    }
}

#[test]
fn remember_choices() {
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("model-choice.txt");
    let format = dir.path().join("format-choice.txt");
    assert_eq!(load_model(&model), Path::new("m"));
    assert_eq!(load_format(&format), Format::Wav);
    for (id, _, _) in MODELS {
        save_choice(&model, Path::new(id)).unwrap();
        assert_eq!(load_model(&model), Path::new(id));
    }
    let custom = dir.path().join("Custom model.pt");
    save_choice(&model, &custom).unwrap();
    for f in [Format::Flac, Format::Wav, Format::Opus] {
        save_choice(&format, Path::new(f.extension())).unwrap();
        assert_eq!(load_format(&format), f);
        assert_eq!(load_model(&model), custom);
    }
}

#[test]
fn remember_output_folder() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("output-folder.txt");
    save_choice(&file, dir.path()).unwrap();
    let folder = Path::new(r"\\nas\Share\音楽 01");
    save_choice(&file, folder).unwrap();
    save_choice(&file, Path::new("")).unwrap();
    assert_eq!(load_folder(&file), folder);
}

#[test]
fn folder_validation_and_timer() {
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Language::English);
    let root = tempfile::tempdir().unwrap();
    app.job.out = root.path().join("new");
    app.job.inputs = vec!["track.wav".into()];
    check_output(&app.job).unwrap();
    assert_eq!(app.job.out.read_dir().unwrap().count(), 0);
    std::fs::write(app.job.out.join("track"), b"keep").unwrap();
    app.start(ctx.clone());
    wait_until_idle(&mut app, &ctx);
    assert!(app.folder_alert && app.error);
    assert_eq!(std::fs::read(app.job.out.join("track")).unwrap(), b"keep");
    let mut track = deformer::TrackTime {
        started: std::time::Instant::now() - std::time::Duration::from_secs(60),
        finished: None,
        fraction: 0.5,
    };
    assert!(track_label(track, Language::English, None).contains("ETA 1.0 min"));
    let first = track_label(track, Language::English, Some(91));
    assert!(first.contains("01:31") && first.contains("ETA 1.0 min"));
    track.fraction = 0.0999;
    let early = track_label(track, Language::English, None);
    assert!(early.starts_with("Elapsed") && !early.contains("ETA"));
    track.fraction = 0.10;
    assert!(track_label(track, Language::English, None).contains("ETA"));
    track.fraction = 1.;
    assert!(track_label(track, Language::English, None).contains("Saving"));
}

#[test]
fn input_and_stems_right_edges_match() {
    for width in [842., 1020.] {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Language::English);
        for loaded in [false, true] {
            if loaded {
                app.add_files(vec!["track.wav".into()]);
            }
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(width, 820.),
                )),
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| app.draw(ctx));
            let card = Palette::new(ctx.style().visuals.dark_mode).card;
            let panels: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(r)
                        if r.fill == card && r.rect.width() > 300. && r.rect.height() > 60. =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(panels.len(), 3, "{panels:?}");
            assert!(
                (panels[0].right() - panels[2].right()).abs() < 1.,
                "{panels:?}"
            );
        }
    }
}

#[test]
fn long_model_label_fits_settings_column() {
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Language::English);
    app.job.ckpt = "paper-adv".into();
    for width in [842., 1020.] {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(width, 820.),
            )),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| app.draw(ctx));
        let button = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Custom file…" => {
                    Some(t.visual_bounding_rect())
                }
                _ => None,
            })
            .expect("custom file button");
        assert!(button.right() < width / 2. - 24., "{button:?} at {width}");
        assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
            if t.galley.text() == NAMES[3] && t.galley.elided && t.visual_bounding_rect().right() < button.left())));
    }
}

#[test]
fn theme_switch() {
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Language::English);
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        ctx.set_theme(theme);
        let _ = ctx.run(Default::default(), |ctx| {
            app.draw(ctx);
            let c = Palette::new(theme == egui::Theme::Dark);
            assert_eq!(ctx.style().visuals.panel_fill, c.bg);
            assert_eq!(ctx.style().visuals.override_text_color, Some(c.ink));
        });
    }
}

#[test]
fn drop_select_stems() {
    check_stems(false)
}

#[test]
#[ignore = "requires CUDA"]
fn drop_select_and_separate() {
    check_stems(true)
}

#[cfg(test)]
fn check_stems(run: bool) {
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Language::English);
    let dir = tempfile::tempdir().unwrap();
    app.job.out = dir.path().into();
    app.job.format = Format::Wav;
    app.job.ckpt = "tests/fixtures/tiny.pt".into();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            vec2(842., 754.),
        )),
        dropped_files: vec![egui::DroppedFile {
            path: Some("tests/fixtures/mix.wav".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    if run {
        app.prepare(&ctx);
        wait_until_idle(&mut app, &ctx);
        assert!(!app.preparing && !app.completed, "{}", app.status);
        assert_eq!(app.job.device, ALL_DEVICES);
        assert_eq!(app.devices[0].0, ALL_DEVICES);
        assert!(app.devices.iter().skip(1).any(|(id, _)| *id != ALL_DEVICES));
    }
    let mut output = ctx.run(input, |ctx| app.draw(ctx));
    assert_eq!(app.job.inputs.len(), 1);
    // Click the rendered controls just as a user would, without a desktop.
    for label in ["Vocals", "Separate track"] {
        if label == "Separate track" {
            assert_eq!(app.language, Language::English);
            assert_eq!(app.job.inputs, [PathBuf::from("tests/fixtures/mix.wav")]);
            assert!(!app.selected[2]);
            let labels: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect();
            for (english, russian) in LABELS {
                assert!(labels.contains(&english), "Missing {english}");
                assert!(!labels.contains(&russian));
            }
            assert!(labels.contains(&"Separate track"));
            assert!(!labels.contains(&"Remix"));
            assert!(labels.contains(&"CUDA ONLY"));
            assert!(labels.contains(&"Custom file…"));
            assert!(!labels.contains(&"Device"));
            assert!(labels.contains(&"Each file gets its own subfolder."));
            assert!(labels.contains(&app.job.out.to_string_lossy().as_ref()));
        }
        if !run && label == "Separate track" {
            break;
        }
        let pos = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing control {label}"));
        for pressed in [true, false] {
            let input = egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            };
            output = ctx.run(input, |ctx| app.draw(ctx));
        }
    }

    assert_eq!(app.selected.iter().filter(|v| **v).count(), 11);
    assert!(!app.selected[2]);
    if !run {
        return;
    }
    assert_eq!(app.job.stems.len(), 11);
    assert!(!app.job.stems.iter().any(|s| s == "vocals"));
    wait_until_idle(&mut app, &ctx);
    assert!(app.completed, "{}", app.status);
    assert_eq!(app.language.message(&app.status), "Done. Files saved.");
    assert_eq!(app.fraction, 1.);
    let manifest = std::fs::read_to_string(app.comparison.as_ref().unwrap()).unwrap();
    assert!(manifest.contains("\tdrums\t") && !manifest.contains("\tvocals\t"));
    assert!(dir.path().join("mix/drums.wav").is_file());
    assert_eq!(dir.path().join("mix").read_dir().unwrap().count(), 11);
}

#[test]
fn language_preference_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("DeFormer/language");
    assert_eq!(Language::load(&file), None);
    for language in [Language::Russian, Language::English] {
        language.save(&file).unwrap();
        assert_eq!(Language::load(&file), Some(language));
    }
    std::fs::write(&file, "invalid").unwrap();
    assert_eq!(Language::load(&file), None);
}

#[test]
fn switching_language_keeps_progress_and_error_details() {
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Language::English);
    let (tx, rx) = mpsc::channel();
    app.worker = Some(rx);
    app.preparing = true;
    tx.send(Event::Progress(Progress {
        message: Message::new("Installing CUDA…", "Установка CUDA…"),
        fraction: 0.25,
        track: None,
    }))
    .unwrap();
    app.update_progress(&ctx);
    assert_eq!(app.language.message(&app.status), "Installing CUDA…");
    app.language = Language::Russian;
    assert_eq!(app.language.message(&app.status), "Установка CUDA…");
    assert_eq!(app.fraction, 0.25);
    let error =
        anyhow::anyhow!("offline").context(Message::new("Setup failed", "Ошибка установки"));
    tx.send(Event::Done(Err(error_message(error)))).unwrap();
    app.update_progress(&ctx);
    assert_eq!(
        app.language.message(&app.status),
        "Ошибка установки: offline"
    );
    app.language = Language::English;
    assert_eq!(app.language.message(&app.status), "Setup failed: offline");
}

#[cfg(test)]
fn wait_until_idle(app: &mut App, ctx: &egui::Context) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1800);
    while app.worker.is_some() {
        assert!(std::time::Instant::now() < deadline, "GUI worker timed out");
        app.update_progress(ctx);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn setup_error_can_be_retried_without_an_audio_file() {
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Language::Russian);
    let (tx, rx) = mpsc::channel();
    app.worker = Some(rx);
    app.preparing = true;
    tx.send(Event::Done(Err("offline".to_owned().into())))
        .unwrap();
    app.update_progress(&ctx);
    assert!(app.error && app.preparing && app.worker.is_none());
    app.add_files(vec!["music.wav".into()]);
    assert_eq!(app.status.english, "offline");
}

fn main() -> eframe::Result<()> {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let _ = std::env::set_current_dir(dir);
    }
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(egui::IconData {
                rgba: include_bytes!("../../assets/DF.rgba").to_vec(),
                width: 64,
                height: 64,
            })
            .with_inner_size([1020., 800.])
            .with_min_inner_size([842., 550.]),
        ..Default::default()
    };
    eframe::run_native(
        "DeFormer Multi-GPU 2.0",
        opts,
        Box::new(|cc| {
            let language = Language::English;
            let mut app = App::new(&cc.egui_ctx, language);
            app.prepare(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}
