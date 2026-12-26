using System.Diagnostics;
using System.IO;
using NAudio.Wave;

namespace StemComparison;

internal sealed class Session : IDisposable
{
    readonly List<Func<WaveStream>> prepared=[];
    public AudioPlayback Audio {get;}=new();
    public AudioPlayback Snapshot(int[] layers){
        var copy=new AudioPlayback();
        try{
            foreach(var open in prepared)copy.Add(open());
            copy.SetMix(true,layers);
            return copy;
        }catch{copy.Dispose();throw;}
    }
    public async Task Load(ComparisonTrack[] tracks,string? ffmpeg,CancellationToken token){
        var previews=new Preview?[tracks.Length];
        var paths=tracks.Select(t=>t.PreviewPath??t.Path).ToArray();
        try{
            await Parallel.ForEachAsync(Enumerable.Range(0,tracks.Length),new ParallelOptions{
                MaxDegreeOfParallelism=Math.Min(4,Environment.ProcessorCount),CancellationToken=token
            },async (i,ct)=>{
                var path=paths[i];
                if(!File.Exists(path))throw new FileNotFoundException($"Cannot find {path}");
                if(Path.GetExtension(path).Equals(".wav",StringComparison.OrdinalIgnoreCase)){
                    try{using var probe=new AudioPlayback();probe.Add(path);return;}
                    catch(Exception e) when(e is InvalidDataException or IOException or ArgumentException or FormatException or InvalidOperationException or NotSupportedException){}
                }
                if(string.IsNullOrWhiteSpace(ffmpeg))throw new InvalidDataException($"FFmpeg is required for {tracks[i].Label}.");
                try{previews[i]=await Decode(ffmpeg,path,ct);}
                catch(InvalidDataException ex){throw new InvalidDataException($"Cannot decode {tracks[i].Label}: {ex.Message}",ex);}
            });
            token.ThrowIfCancellationRequested();
            for(int i=0;i<paths.Length;i++){
                string file=paths[i];
                Func<WaveStream> open=previews[i] is {} data ? data.Open : ()=>new WaveFileReader(file);
                Audio.Add(open());
                prepared.Add(open);
            }
        }finally{foreach(var p in previews)p?.Release();}
    }
    static async Task<Preview> Decode(string exe,string path,CancellationToken ct){
        var info=new ProcessStartInfo(exe){UseShellExecute=false,CreateNoWindow=true,RedirectStandardError=true,RedirectStandardOutput=true};
        foreach(var arg in new[]{"-nostdin","-v","error","-protocol_whitelist","file,pipe","-threads","1","-i",path,"-map","0:a:0","-vn","-ar","48000","-ac","2","-c:a","pcm_f32le","-f","f32le","pipe:1"})info.ArgumentList.Add(arg);
        using var p=Process.Start(info)!;
        void Stop(){try{p.Kill(true);}catch{}}
        using var stop=ct.Register(Stop);
        var errors=p.StandardError.ReadToEndAsync();
        var preview=new Preview();
        try{
            var b=new byte[65536];
            int n;
            while((n=await p.StandardOutput.BaseStream.ReadAsync(b,ct))>0)preview.Write(b,0,n);
            await p.WaitForExitAsync(ct);
            ct.ThrowIfCancellationRequested();
            string error=(await errors).Trim();
            if(p.ExitCode!=0 || preview.Length==0 || preview.Length%8!=0)
                throw new InvalidDataException(error.Length>0?error:$"FFmpeg exited {p.ExitCode} without complete audio.");
            preview.Flush();
            preview.Position=0;
            return preview;
        }catch{Stop();preview.Dispose();throw;}
    }
    public void Dispose(){Audio.Dispose();prepared.Clear();}
}
