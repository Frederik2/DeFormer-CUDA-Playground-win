//! Each CUDA context stays on its own thread. The coordinator owns all
//! progress, overlap-add and publication, regardless of completion order.
use super::*;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Instant;

pub(super) struct Track {
    pub sums: Vec<Stereo>,
    pub norm: Vec<f32>,
    pub sr: u32,
    pub n_in: usize,
    audio: Arc<Stereo>,
    offsets: Vec<usize>,
    started: Instant,
    sent: usize,
    merged: usize,
}
impl Track {
    fn open(
        input: &Path,
        seg: usize,
        overlap: f64,
        stems: usize,
        notify: impl FnMut(String) -> Result<()>,
    ) -> Result<Self> {
        let started = Instant::now();
        let (data, sr) = audio::read_media(input, notify)
            .with_context(|| format!("Reading {}", input.display()))?;
        let n_in = data.len();
        let audio = Arc::new(audio::resample(data, sr, RATE));
        let n = audio.len();
        Ok(Self {
            audio,
            sr,
            n_in,
            started,
            offsets: starts(n, seg, overlap),
            sums: vec![vec![[0.; 2]; n]; stems],
            norm: vec![0.; n],
            sent: 0,
            merged: 0,
        })
    }

    fn merge(
        &mut self,
        work: Pending,
        window: &[f32],
        check: &impl Fn() -> Result<()>,
    ) -> Result<()> {
        let frames = work.frames.context("Missing CUDA output")?;
        let seg = window.len();
        let stride = seg * self.sums.len();
        for i in work.indices {
            check()?;
            let start = self.offsets[self.merged];
            let stems = &frames[i * stride..(i + 1) * stride];
            for (acc, stem) in self.sums.iter_mut().zip(stems.chunks_exact(seg)) {
                for ((out, sample), &w) in acc[start..].iter_mut().zip(stem).zip(window) {
                    out[0] += w * sample[0];
                    out[1] += w * sample[1];
                }
            }
            for (dst, w) in self.norm[start..].iter_mut().zip(window) {
                *dst += w;
            }
            self.merged += 1;
        }
        Ok(())
    }
}

struct Pending {
    track: usize,
    start: usize,
    indices: Vec<usize>,
    fraction: f32,
    frames: Option<Stereo>,
}
struct Work {
    audio: Arc<Stereo>,
    batch: Vec<usize>,
}
struct Worker {
    device: usize,
    tx: mpsc::Sender<Work>,
    batch: usize,
    pending: Option<Pending>,
}
enum Event {
    Ready(usize, usize),
    Progress(f32),
    Complete(Stereo),
    Failed(anyhow::Error),
}

pub(super) fn process(
    job: &Job,
    ids: &[usize],
    devices: &[usize],
    path: &Path,
    check: &(impl Fn() -> Result<()> + Sync),
    report: &mut impl FnMut(Progress),
    mut save: impl FnMut(usize, Track) -> Result<()>,
) -> Result<()> {
    let count = job.inputs.len();
    let fail = AtomicBool::new(false);
    let stopped = || {
        check()?;
        ensure!(!fail.load(Ordering::Relaxed), "Worker stopped");
        Ok(())
    };
    let check = &stopped;
    std::thread::scope(|scope| {
        let (events, rx) = mpsc::channel();
        let mut workers = Vec::new();
        let label = devices
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        report(Progress {
            message: format!("Loading {} · CUDA {label}", path.display()).into(),
            fraction: 0.,
            track: None,
        });
        check()?;
        for (slot, &device) in devices.iter().enumerate() {
            let (tx, requests) = mpsc::channel::<Work>();
            workers.push(Worker {
                device,
                tx,
                batch: 0,
                pending: None,
            });
            let events = events.clone();
            scope.spawn(move || {
                let send = |event| {
                    let _ = events.send((slot, event));
                };
                let run = || -> Result<()> {
                    let gpu = model::Gpu::load(path, device, |_| check())?;
                    send(Event::Ready(
                        gpu.cfg.segment,
                        gpu.batch_size(job.batch_size)?,
                    ));
                    for work in requests {
                        check()?;
                        let spec = gpu.stft(&work.audio, &work.batch)?;
                        let output = gpu.forward(spec, ids, check, |p| send(Event::Progress(p)))?;
                        check()?;
                        send(Event::Complete(gpu.istft(output)?));
                    }
                    Ok(())
                };
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("GPU worker panicked")));
                if let Err(e) = result {
                    send(Event::Failed(e.context(format!("CUDA {device}"))));
                }
            });
        }
        drop(events);
        let result = (|| -> Result<()> {
            let mut segment = None;
            for _ in devices {
                match rx.recv()? {
                    (slot, Event::Ready(seg, batch)) => {
                        ensure!(
                            *segment.get_or_insert(seg) == seg,
                            "Model mismatch across GPUs"
                        );
                        workers[slot].batch = batch;
                    }
                    (_, Event::Failed(e)) => return Err(e),
                    _ => anyhow::bail!("Unexpected worker response"),
                }
            }
            let seg = segment.context("No CUDA workers")?;
            let window = hann(seg);
            let mut tracks = VecDeque::new();
            let mut head = 0;
            while head < count {
                check()?;
                // Limit decoded tracks and outstanding result buffers to one per GPU.
                while tracks.len() < workers.len() && head + tracks.len() < count {
                    let input = &job.inputs[head + tracks.len()];
                    tracks.push_back(Track::open(
                        input,
                        seg,
                        job.overlap,
                        ids.len(),
                        |message| {
                            report(Progress {
                                message: message.into(),
                                track: None,
                                fraction: head as f32 / count as f32,
                            });
                            check()
                        },
                    )?);
                    check()?;
                }
                let solo = tracks.len() == 1;
                for slot in 0..workers.len() {
                    if workers[slot].pending.is_some() {
                        continue;
                    }
                    // Give each input a GPU first, then share remaining windows.
                    let Some((idx, t)) = tracks
                        .iter_mut()
                        .enumerate()
                        .filter(|(_, t)| t.sent < t.offsets.len())
                        .min_by_key(|(_, t)| t.sent - t.merged)
                    else {
                        break;
                    };
                    let idle = workers.iter().filter(|w| w.pending.is_none()).count();
                    let worker = &mut workers[slot];
                    let left = t.offsets.len() - t.sent;
                    let limit = worker.batch.min(left.div_ceil(if solo { idle } else { 1 }));
                    let (batch, indices) = window_batch(&t.audio, &t.offsets[t.sent..], seg, limit);
                    let start = t.sent;
                    t.sent += indices.len();
                    worker.pending = Some(Pending {
                        track: head + idx,
                        start,
                        indices,
                        fraction: 0.,
                        frames: None,
                    });
                    worker
                        .tx
                        .send(Work {
                            audio: t.audio.clone(),
                            batch,
                        })
                        .map_err(|_| anyhow::anyhow!("CUDA worker disconnected"))?;
                }
                let mut total = head as f64;
                let mut current = 0.;
                for (idx, t) in tracks.iter().enumerate() {
                    let partial = workers
                        .iter()
                        .filter_map(|w| w.pending.as_ref())
                        .filter(|p| p.track == head + idx)
                        .map(|p| p.indices.len() as f64 * p.fraction as f64)
                        .sum::<f64>();
                    let f = (t.merged as f64 + partial) / t.offsets.len() as f64;
                    if idx == 0 {
                        current = f as f32;
                    }
                    total += f;
                }
                let input = &job.inputs[head];
                let mut timing = TrackTime {
                    started: tracks[0].started,
                    fraction: current,
                    finished: None,
                };
                let name = input.file_name().unwrap().to_string_lossy();
                if tracks[0].merged == tracks[0].offsets.len() {
                    report(Progress {
                        message: format!(
                            "Saving {name}\nSegments completed: {} of {}",
                            tracks[0].merged,
                            tracks[0].offsets.len()
                        )
                        .into(),
                        track: Some(timing),
                        fraction: (total / count as f64) as f32,
                    });
                    save(head, tracks.pop_front().unwrap())?;
                    timing.finished = Some(Instant::now());
                    report(Progress {
                        message: format!("Saved {name}").into(),
                        track: Some(timing),
                        fraction: (total / count as f64) as f32,
                    });
                    head += 1;
                    continue;
                }
                let status = workers
                    .iter()
                    .filter_map(|w| {
                        w.pending
                            .as_ref()
                            .filter(|p| p.frames.is_none())
                            .map(|p| format!("GPU {}: file {}", w.device, p.track + 1))
                    })
                    .collect::<Vec<_>>()
                    .join("   ");
                report(Progress {
                    message: format!(
                        "File {} of {}: {name}\nSegments completed: {} of {}    {status}",
                        head + 1,
                        count,
                        tracks[0].merged,
                        tracks[0].offsets.len()
                    )
                    .into(),
                    track: Some(timing),
                    fraction: (total / count as f64) as f32,
                });
                let (slot, event) = rx.recv()?;
                if let Event::Failed(e) = event {
                    return Err(e);
                }
                let pending = workers[slot]
                    .pending
                    .as_mut()
                    .context("Unexpected GPU response")?;
                match event {
                    Event::Progress(f) => pending.fraction = f.min(0.999),
                    Event::Complete(frames) => {
                        pending.frames = Some(frames);
                        pending.fraction = 1.;
                        // A faster device may finish later windows first. Only merge
                        // consecutive windows, preserving floating-point addition order.
                        while let Some(w) = workers.iter_mut().find(|w| {
                            w.pending.as_ref().is_some_and(|p| {
                                p.frames.is_some() && tracks[p.track - head].merged == p.start
                            })
                        }) {
                            let p = w.pending.take().unwrap();
                            tracks[p.track - head].merge(p, &window, check)?;
                        }
                    }
                    _ => anyhow::bail!("Unexpected GPU event"),
                }
            }
            Ok(())
        })();
        fail.store(true, Ordering::Relaxed);
        drop(workers);
        result
    })
}
