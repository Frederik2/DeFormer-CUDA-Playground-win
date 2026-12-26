use clap::Parser;
use deformer::Job;
use std::io::IsTerminal;
use std::sync::atomic::AtomicBool;

fn main() -> anyhow::Result<()> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--resolve-ffmpeg")
    {
        let path = deformer::ffmpeg::resolve(|s| {
            eprintln!("{s}");
            Ok(())
        })?;
        println!("{}", path.display());
        return Ok(());
    }
    let interactive = std::io::stderr().is_terminal();
    let mut previous = String::new();
    let result = Job::parse().separate(
        &AtomicBool::new(false),
        |p| {
            if interactive {
                eprint!("\r{:5.1}%   {:<72}", p.fraction * 100., p.message);
            } else if p.message.english != previous {
                eprintln!("{}", p.message);
                previous = p.message.english;
            }
        },
        &std::env::current_exe()?.with_file_name("Comparisons"),
    );
    if interactive {
        eprintln!();
    }
    eprintln!("Comparison saved to {}", result?.display());
    Ok(())
}
