mod audio;
mod checkpoint;
mod cuda;
pub mod ffmpeg;
pub use cuda::{cuda_devices, prepare_cuda, prepare_cuda_on};
mod model;
mod scheduler;

pub const ALL_DEVICES: usize = usize::MAX;
fn parse_device(value: &str) -> std::result::Result<usize, String> {
    if value.eq_ignore_ascii_case("all") {
        Ok(ALL_DEVICES)
    } else {
        value
            .parse::<u32>()
            .map(|n| n as usize)
            .map_err(|_| "Use all or a CUDA device number".into())
    }
}
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use audio::{Stereo, hann};
pub use checkpoint::MODELS;
use clap::{Parser, ValueEnum};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

pub const STEMS: [&str; 12] = [
    "drums",
    "bass",
    "vocals",
    "piano",
    "ac_guitar",
    "e_guitar",
    "wind",
    "pitched_perc",
    "keys",
    "sitar",
    "sfx",
    "strings",
];
const RATE: u32 = 44100;
pub const DEFAULT_BATCH_SIZE: usize = 4;
pub const MAX_BATCH_SIZE: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Wav,
    Flac,
    Opus,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Flac => "flac",
            Self::Opus => "opus",
        }
    }
}

#[derive(Clone, Debug, Parser)]
#[command(
    version = "2.1",
    about = "Separate music into 12 instrument stems with DeFormer"
)]
pub struct Job {
    /// All compatible GPUs or one CUDA device number
    #[arg(long, default_value = "all", value_parser=parse_device)]
    pub device: usize,
    /// Input audio files
    #[arg(required = true)]
    pub inputs: Vec<PathBuf>,
    /// Local .pt file or official model (s, m, paper, paper-adv). Models are cached in ./models
    #[arg(long, default_value = "m")]
    pub ckpt: PathBuf,
    /// Parent folder for per-song results
    #[arg(short, long, default_value = "separated")]
    pub out: PathBuf,
    /// Comma-separated output stems (default: all)
    #[arg(long,value_delimiter=',',value_parser=clap::builder::PossibleValuesParser::new(STEMS))]
    pub stems: Vec<String>,
    /// Omit these stems from the full set, e.g. --exclude vocals
    #[arg(long, value_delimiter=',', conflicts_with="stems", value_parser=clap::builder::PossibleValuesParser::new(STEMS))]
    pub exclude: Vec<String>,
    /// Fraction shared by adjacent windows, in [0,1)
    #[arg(long, default_value_t = 0.5)]
    pub overlap: f64,
    /// Maximum windows per network batch (1-16). Reduced to fit available VRAM
    #[arg(long, default_value_t = DEFAULT_BATCH_SIZE)]
    pub batch_size: usize,
    /// 32-bit float WAV, 24-bit PCM FLAC or 160 kbps stereo Opus
    #[arg(long,value_enum,default_value_t=Format::Wav)]
    pub format: Format,
    /// Replace existing output files
    #[arg(long)]
    pub overwrite: bool,
}

// The GUI can change language while a worker is sending progress. Paths,
// counters and other language-independent messages only need one string.
#[derive(Debug, Default)]
pub struct Message {
    pub english: String,
    pub russian: Option<String>,
}

impl Message {
    pub fn new(english: impl Into<String>, russian: impl Into<String>) -> Self {
        Self {
            english: english.into(),
            russian: Some(russian.into()),
        }
    }
}

impl From<String> for Message {
    fn from(english: String) -> Self {
        Self {
            english,
            russian: None,
        }
    }
}

impl std::fmt::Display for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.english.fmt(f)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TrackTime {
    pub started: std::time::Instant,
    pub fraction: f32,
    pub finished: Option<std::time::Instant>,
}

pub struct Progress {
    pub message: Message,
    pub fraction: f32,
    pub track: Option<TrackTime>,
}

fn starts(n: usize, segment: usize, overlap: f64) -> Vec<usize> {
    let last = n.saturating_sub(segment);
    let step = ((segment as f64 * (1. - overlap)).round_ties_even() as usize).max(1);
    let mut offsets: Vec<_> = (0..=last).step_by(step).collect();
    if offsets.last() != Some(&last) {
        offsets.push(last);
    }
    offsets
}

// Run the network once for identical windows (e.g. loops or silence).
// The indices replay their results in the original overlap-add order.
fn window_batch(
    audio: &[[f32; 2]],
    offsets: &[usize],
    segment: usize,
    limit: usize,
) -> (Vec<usize>, Vec<usize>) {
    let len = segment.min(audio.len());
    let samples = |start: usize| audio[start..start + len].as_flattened();
    let mut unique = Vec::with_capacity(limit);
    let mut indices = Vec::with_capacity(limit);
    for &start in offsets {
        let window = samples(start);
        if let Some(i) = unique.iter().position(|&s| {
            samples(s)
                .iter()
                .zip(window)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        }) {
            indices.push(i);
        } else {
            // stft transfers a contiguous range. Bound it even after a long loop.
            if unique.len() == limit || start - offsets[0] > (limit - 1) * segment {
                break;
            }
            indices.push(unique.len());
            unique.push(start);
        }
    }
    (unique, indices)
}

impl Job {
    fn selected(&self) -> Result<Vec<usize>> {
        ensure!(!self.inputs.is_empty(), "Choose at least one audio file");
        ensure!(!self.out.as_os_str().is_empty(), "Choose an output folder");
        ensure!(
            (0.0..1.0).contains(&self.overlap),
            "Overlap must be in [0,1)"
        );
        ensure!(
            (1..=MAX_BATCH_SIZE).contains(&self.batch_size),
            "Batch size must be between 1 and {MAX_BATCH_SIZE}"
        );
        ensure!(
            self.stems.is_empty() || self.exclude.is_empty(),
            "Choose either --stems or --exclude"
        );
        let names = if self.stems.is_empty() {
            &self.exclude
        } else {
            &self.stems
        };
        let mut ids = Vec::new();
        for stem in names {
            let id = STEMS
                .iter()
                .position(|&s| s == stem)
                .with_context(|| format!("Unknown stem {stem}"))?;
            ensure!(!ids.contains(&id), "Duplicate stem {stem}");
            ids.push(id);
        }
        if self.stems.is_empty() {
            ids = (0..STEMS.len()).filter(|id| !ids.contains(id)).collect();
        }
        ensure!(!ids.is_empty(), "Select at least one stem");
        Ok(ids)
    }

    pub fn run(&self, cancel: &AtomicBool, report: impl FnMut(Progress)) -> Result<()> {
        self.run_inner(cancel, report, None)
    }

    pub fn separate(
        &self,
        cancel: &AtomicBool,
        report: impl FnMut(Progress),
        sessions: &std::path::Path,
    ) -> Result<PathBuf> {
        self.separate_live(cancel, report, sessions, |_| {})
    }

    pub fn separate_live(
        &self,
        cancel: &AtomicBool,
        report: impl FnMut(Progress),
        sessions: &std::path::Path,
        mut published: impl FnMut(&std::path::Path),
    ) -> Result<PathBuf> {
        use std::io::Write;
        let mut manifest = String::new();
        let first = self.inputs.first().context("No input file")?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis();
        let name = first
            .file_stem()
            .context("Missing file name")?
            .to_string_lossy();
        let path = sessions.join(format!(
            "{stamp}-{}.dfcompare",
            name.chars().take(55).collect::<String>()
        ));
        let mut publish = |line: &str| -> Result<()> {
            let first = manifest.is_empty();
            manifest.push_str(line);
            std::fs::create_dir_all(sessions)?;
            let mut tmp = tempfile::NamedTempFile::new_in(sessions)?;
            tmp.write_all(manifest.as_bytes())?;
            if first {
                tmp.persist_noclobber(&path)?;
            } else {
                tmp.persist(&path)?;
            }
            published(&path);
            Ok(())
        };
        self.run_inner(cancel, report, Some(&mut publish))?;
        Ok(path)
    }

    fn run_inner(
        &self,
        cancel: &AtomicBool,
        mut report: impl FnMut(Progress),
        mut manifest: Option<&mut dyn FnMut(&str) -> Result<()>>,
    ) -> Result<()> {
        let ids = self.selected()?;
        let outputs: Vec<_> = ids.iter().map(|&id| STEMS[id]).collect();
        let mut dirs = HashSet::new();
        let mut paths = Vec::new();
        for input in &self.inputs {
            ensure!(input.is_file(), "File not found: {}", input.display());
            let dir = self
                .out
                .join(input.file_stem().context("Missing file name")?);
            ensure!(
                dirs.insert(dir.to_string_lossy().to_lowercase()),
                "Duplicate output folder: {}",
                dir.display()
            );
            let mut files = Vec::new();
            for name in &outputs {
                let file = dir.join(format!("{name}.{}", self.format.extension()));
                ensure!(
                    self.overwrite || !file.exists(),
                    "{} exists. Choose another folder or enable overwrite.",
                    file.display()
                );
                if file.exists() {
                    let target = file.canonicalize()?;
                    ensure!(
                        !self
                            .inputs
                            .iter()
                            .any(|p| p.canonicalize().ok().as_ref() == Some(&target)),
                        "Output would replace an input"
                    );
                }
                files.push(file);
            }
            paths.push((dir, files));
        }

        let check = || {
            ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
            Ok(())
        };
        check()?;
        let devices = if self.device == ALL_DEVICES {
            cuda_devices()?.into_iter().map(|d| d.0).collect::<Vec<_>>()
        } else {
            vec![self.device]
        };
        ensure!(!devices.is_empty(), "No compatible CUDA devices found");
        for &device in &devices {
            prepare_cuda_on(device, cancel, &mut report)?;
        }
        let path = checkpoint::resolve(&self.ckpt, |message| {
            report(Progress {
                message,
                track: None,
                fraction: 0.,
            });
            check()
        })?;
        if matches!(self.format, Format::Opus) {
            ffmpeg::resolve(|s| {
                report(Progress {
                    message: s.into(),
                    track: None,
                    fraction: 0.,
                });
                check()
            })?;
        }
        scheduler::process(
            self,
            &ids,
            &devices,
            &path,
            &check,
            &mut report,
            |index, track| {
                let input = &self.inputs[index];
                let (dir, files) = &paths[index];
                let scheduler::Track {
                    sums,
                    norm,
                    sr,
                    n_in,
                    ..
                } = track;
                std::fs::create_dir_all(dir)?;
                for (mut stem, file) in sums.into_iter().zip(files) {
                    check()?;
                    for (frame, &w) in stem.iter_mut().zip(&norm) {
                        frame[0] /= w;
                        frame[1] /= w;
                    }
                    let mut stem = audio::resample(stem, RATE, sr);
                    stem.truncate(n_in);
                    audio::write(file, &stem, sr, self.format, self.overwrite)
                        .with_context(|| format!("Writing {}", file.display()))?;
                }
                if let Some(publish) = manifest.as_deref_mut() {
                    let mut text = String::new();
                    text.push_str(&std::path::absolute(input)?.to_string_lossy());
                    for (id, path) in outputs.iter().zip(files) {
                        text.push_str(&format!("\t{id}\t{}", std::path::absolute(path)?.display()));
                    }
                    text.push('\n');
                    publish(&text)?;
                }
                Ok(())
            },
        )
    }
}
