use anyhow::{Context, Result, bail, ensure};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
    sync::Mutex,
};

pub fn command(exe: &std::path::Path) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}
fn works(path: &std::path::Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Ok(mut child) = command(path)
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    for _ in 0..100 {
        if let Ok(Some(status)) = child.try_wait() {
            return status.success();
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}
static FOUND: Mutex<Option<PathBuf>> = Mutex::new(None);
pub fn resolve(mut notify: impl FnMut(String) -> Result<()>) -> Result<PathBuf> {
    let mut cache = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(path) = cache.as_ref().filter(|p| p.is_file()) {
        return Ok(path.clone());
    }
    let root = std::env::current_exe()?
        .parent()
        .context("Missing application path")?
        .to_owned();
    let mut dirs = vec![root.clone()];
    dirs.extend(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|p| p.is_absolute()),
    );
    #[cfg(windows)]
    {
        let mut roots = vec![
            PathBuf::from(r"C:\ffmpeg"),
            r"C:\tools\ffmpeg".into(),
            r"C:\UVR6".into(),
            r"C:\ProgramData\chocolatey".into(),
            r"C:\Program Files\ffmpeg".into(),
            r"C:\Program Files (x86)\ffmpeg".into(),
        ];
        if let Some(home) = std::env::var_os("USERPROFILE") {
            roots.push(PathBuf::from(home).join(r"scoop\apps\ffmpeg\current"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            roots.extend([
                local.join(r"Microsoft\WinGet\Links"),
                local.join(r"Programs\ffmpeg"),
                local.join("ffmpeg"),
            ]);
            for pkg in std::fs::read_dir(local.join(r"Microsoft\WinGet\Packages"))
                .into_iter()
                .flatten()
                .flatten()
            {
                if pkg
                    .file_name()
                    .to_string_lossy()
                    .to_lowercase()
                    .contains("ffmpeg")
                {
                    for sub in std::fs::read_dir(pkg.path())
                        .into_iter()
                        .flatten()
                        .flatten()
                    {
                        if sub.file_name().to_string_lossy().starts_with("ffmpeg") {
                            roots.push(sub.path());
                        }
                    }
                }
            }
        }
        for r in roots {
            dirs.extend([r.join("bin"), r]);
        }
    }
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Some(p) = dirs.iter().map(|d| d.join(name)).find(|p| works(p)) {
        *cache = Some(p.clone());
        return Ok(p);
    }
    notify("FFmpeg not found".into())?;
    #[cfg(not(windows))]
    bail!("Install FFmpeg on PATH");
    #[cfg(windows)]
    {
        let dest = root.join(name);
        if dest.exists() {
            bail!(
                "Cannot run {}. Repair or move this executable.",
                dest.display()
            );
        }
        download(&dest, &mut notify)
            .context("FFmpeg setup failed. Place ffmpeg.exe beside DeFormer or on PATH")?;
        *cache = Some(dest.clone());
        Ok(dest)
    }
}
#[cfg(windows)]
fn download(dest: &std::path::Path, notify: &mut impl FnMut(String) -> Result<()>) -> Result<()> {
    use std::time::Duration;
    let url = "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip";
    let client = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .new_agent();
    notify("Downloading FFmpeg Essentials from gyan.dev".into())?;
    let hash = client
        .get(format!("{url}.sha256"))
        .call()?
        .body_mut()
        .read_to_string()?;
    let expected = hash
        .split_whitespace()
        .next()
        .context("Missing FFmpeg checksum")?;
    ensure!(expected.len() == 64, "Invalid FFmpeg checksum");
    let input = client.get(url).call()?.into_body().into_reader();
    install(dest, expected, input, notify)
}
#[cfg(windows)]
fn install(
    dest: &std::path::Path,
    expected: &str,
    mut input: impl std::io::Read,
    notify: &mut impl FnMut(String) -> Result<()>,
) -> Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::{Seek, Write};
    let root = dest.parent().unwrap();
    let mut archive = tempfile::tempfile_in(root)?;
    let mut h = Sha256::new();
    let mut buf = vec![0; 262144];
    let mut size = 0;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n;
        ensure!(size <= 512 * 1024 * 1024, "Unexpected FFmpeg archive size");
        h.update(&buf[..n]);
        archive.write_all(&buf[..n])?;
        if size >> 20 != (size - n) >> 20 {
            notify(format!("Downloading FFmpeg: {} MiB", size >> 20))?;
        }
    }
    ensure!(
        format!("{:x}", h.finalize()).eq_ignore_ascii_case(expected),
        "FFmpeg checksum mismatch"
    );
    notify("Installing FFmpeg".into())?;
    archive.rewind()?;
    let mut zip = zip::ZipArchive::new(archive)?;
    let name = zip
        .file_names()
        .filter_map(Result::ok)
        .find(|f| f.ends_with("/bin/ffmpeg.exe"))
        .context("Missing ffmpeg.exe")?
        .into_owned();
    let mut entry = zip.by_name(&name)?;
    ensure!(
        entry.size() <= 512 * 1024 * 1024,
        "Unexpected FFmpeg binary size"
    );
    let mut temp = tempfile::Builder::new().suffix(".exe").tempfile_in(root)?;
    std::io::copy(&mut entry, &mut temp)?;
    let temp = temp.into_temp_path();
    ensure!(works(&temp), "Downloaded FFmpeg failed to start");
    if let Err(e) = temp.persist_noclobber(dest)
        && !works(dest)
    {
        return Err(e.into());
    }
    Ok(())
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "uses a local FFmpeg installation"]
fn check_archive() -> Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek};
    let exe = resolve(|_| Ok(()))?;
    let dir = tempfile::tempdir()?;
    let dest = dir.path().join("ffmpeg.exe");
    let mut archive = zip::ZipWriter::new(tempfile::tempfile()?);
    archive.start_file(
        "ffmpeg-test/bin/ffmpeg.exe",
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )?;
    std::io::copy(&mut std::fs::File::open(exe)?, &mut archive)?;
    let mut data = archive.finish()?;
    data.rewind()?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 65536];
    loop {
        let n = data.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    assert!(install(&dest, "invalid", &b"bad"[..], &mut |_| Ok(())).is_err());
    assert!(!dest.exists());
    data.rewind()?;
    install(&dest, &format!("{:x}", hash.finalize()), data, &mut |_| {
        Ok(())
    })?;
    assert!(works(&dest));
    assert_eq!(dir.path().read_dir()?.count(), 1);
    Ok(())
}
