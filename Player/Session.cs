using System.Diagnostics;
using System.IO;

namespace StemComparison;

internal sealed class Session : IDisposable
{
    readonly string folder = Path.Combine(Path.Combine(AppContext.BaseDirectory,"previews"), "StemComparison-" + Guid.NewGuid().ToString("N"));
    readonly List<(string Path, bool Raw)> prepared = [];
    public AudioPlayback Snapshot(int[] layers)
    {
        var copy = new AudioPlayback();
        try {
            foreach (var t in prepared) copy.Add(t.Path, t.Raw);
            copy.SetMix(true, layers);
            return copy;
        } catch { copy.Dispose(); throw; }
    }
    public AudioPlayback Audio { get; } = new();

    public async Task Load(ComparisonTrack[] tracks, string? ffmpeg, CancellationToken token)
    {
        foreach (var track in tracks)
        {
            token.ThrowIfCancellationRequested();
            string path = track.PreviewPath ?? track.Path;
            if (!File.Exists(path)) throw new FileNotFoundException($"Cannot find {path}");
            try { Audio.Add(path); prepared.Add((path,false)); continue; }
            catch (Exception ex) when (ex is InvalidDataException or IOException or ArgumentException or FormatException or InvalidOperationException or NotSupportedException)
            {
                if (string.IsNullOrWhiteSpace(ffmpeg))
                    throw new InvalidDataException($"Set FFmpegPath or supply a 48 kHz stereo float WAV for {track.Label}.", ex);
            }
            Directory.CreateDirectory(folder);
            var wav = Path.Combine(folder, Guid.NewGuid() + ".f32");
            var info = new ProcessStartInfo(ffmpeg) { UseShellExecute=false, CreateNoWindow=true, RedirectStandardError=true };
            foreach (var arg in new[]{"-nostdin","-loglevel","error","-i",path,"-map","0:a:0","-vn","-ar","48000","-ac","2","-c:a","pcm_f32le","-f","f32le",wav})
                info.ArgumentList.Add(arg);
            using var p = Process.Start(info)!;
            using var registration = token.Register(() => { try { p.Kill(); } catch (InvalidOperationException) {} });
            var error = await p.StandardError.ReadToEndAsync().ConfigureAwait(false);
            await p.WaitForExitAsync().ConfigureAwait(false);
            token.ThrowIfCancellationRequested();
            if (p.ExitCode != 0) throw new InvalidDataException($"Cannot decode {track.Label}. {error.Trim()}");
            Audio.Add(wav, raw:true); prepared.Add((wav,true));
        }
    }

    public void Dispose()
    {
        Audio.Dispose();
        try { if (Directory.Exists(folder)) Directory.Delete(folder,true); }
        catch (IOException) {}
        catch (UnauthorizedAccessException) {}
    }
}
