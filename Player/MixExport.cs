using System.Diagnostics;
using System.IO;

namespace StemComparison;

internal static class MixExport
{
    internal static readonly Dictionary<string,string[]> Formats = new(StringComparer.OrdinalIgnoreCase) {
        [".wav"] = ["-c:a","pcm_f32le","-rf64","auto"],
        [".flac"] = ["-c:a","flac","-sample_fmt","s32","-bits_per_raw_sample","24"],
        [".opus"] = ["-c:a","libopus","-b:a","160k","-vbr","off"],
        [".mp3"] = ["-c:a","libmp3lame","-b:a","320k"],
        [".ogg"] = ["-c:a","libvorbis","-q:a","7"],
        [".m4a"] = ["-c:a","aac","-b:a","256k"],
        [".aac"] = ["-c:a","aac","-b:a","256k"]
    };
    public static async Task Write(AudioPlayback bank, string exe, string output, CancellationToken token)
    {
        var ext = Path.GetExtension(output);
        var options = Formats[ext];
        var temp = Path.Combine(Path.GetDirectoryName(output)!, Guid.NewGuid().ToString("N")+ext);
        try {
            var info = new ProcessStartInfo(exe) { UseShellExecute=false, CreateNoWindow=true,
                RedirectStandardInput=true, RedirectStandardError=true };
            foreach (var arg in new[]{"-nostdin","-loglevel","error","-f","f32le","-ar","48000","-ac","2","-i","pipe:0"}
                .Concat(options).Append(temp)) info.ArgumentList.Add(arg);
            using var proc = Process.Start(info)!;
            using var reg = token.Register(() => { try { proc.Kill(); } catch(InvalidOperationException) {} });
            var errors = proc.StandardError.ReadToEndAsync();
            IOException? failure = null;
            try {
                using var stream = proc.StandardInput.BaseStream;
                var buffer = new float[32768];
                var bytes = new byte[buffer.Length*sizeof(float)];
                int n;
                while ((n = bank.Read(buffer,0,buffer.Length))>0 && !token.IsCancellationRequested) {
                    Buffer.BlockCopy(buffer,0,bytes,0,n*sizeof(float));
                    await stream.WriteAsync(bytes.AsMemory(0,n*sizeof(float))).ConfigureAwait(false);
                }
            } catch(IOException e) { failure = e; }
            await proc.WaitForExitAsync().ConfigureAwait(false);
            token.ThrowIfCancellationRequested();
            string error = await errors.ConfigureAwait(false);
            if (proc.ExitCode != 0) throw new IOException(error.Trim());
            if (failure != null) throw failure;
            File.Move(temp,output,true);
        } finally { if (File.Exists(temp)) File.Delete(temp); }
    }
}
