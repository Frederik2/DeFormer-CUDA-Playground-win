using System.IO;
using System.Windows;
using System.Windows.Threading;
using System.Windows.Controls;
using NAudio.Wave;
using StemComparison;

class Program
{
    static void Check(bool ok, string detail) { if (!ok) throw new Exception(detail); }
    [STAThread] static int Main(string[] args)
    {
        var app = new Application();
        app.Startup += async (_,_) =>
        {
            var dir = Directory.CreateTempSubdirectory();
            try
            {
                string Make(string name, int frames, bool pcm = false)
                {
                    var path = Path.Combine(dir.FullName,name+".wav");
                    using var w = new WaveFileWriter(path,pcm ? new WaveFormat(44100,16,1) : WaveFormat.CreateIeeeFloatWaveFormat(48000,2));
                    for (int i=0;i<frames;i++) for (int c=0;c<w.WaveFormat.Channels;c++) w.WriteSample(i/100000f);
                    return path;
                }
                if(args.Length>1) {
                    var previews = Directory.EnumerateFiles(args[1],"*.f32",SearchOption.AllDirectories)
                        .Where(p=>new FileInfo(p).Length >= 2*384000)
                        .OrderByDescending(File.GetCreationTimeUtc).Take(13).ToArray();
                    foreach(var path in previews) {
                        using var raw = new AudioPlayback();
                        raw.Add(path,true);
                        using var reference = File.OpenRead(path);
                        int start = (int)Math.Min(60,reference.Length/384000-2);
                        raw.Seek(start); reference.Position = start*384000;
                        var wave = new NAudio.Wave.SampleProviders.SampleToWaveProvider(raw);
                        byte[] bytes = new byte[7680], expected = new byte[7680];
                        for(int k=0;k<100;k++) {
                            reference.ReadExactly(expected);
                            int got=wave.Read(bytes,0,bytes.Length);
                            Check(got==expected.Length,"premature EOF");
                            if (!expected.SequenceEqual(bytes)) {
                                var diff=Enumerable.Range(0,bytes.Length/4).Select(i=>Math.Abs(BitConverter.ToSingle(bytes,i*4)-BitConverter.ToSingle(expected,i*4))).ToArray();
                                Console.WriteLine($"block {k}, got {got}, max {diff.Max()}, nonzero {diff.Count(v=>v!=0)}, {Convert.ToHexString(bytes[..20])} vs {Convert.ToHexString(expected[..20])}");
                                Check(diff.Max()==0,"wave mismatch");
                            }
                        }
                    }
                    Console.WriteLine($"Verified {previews.Length} existing preview streams against float output");
                }
                // Exercise the same byte provider Windows pulls from, using opposite
                // signals to make any abrupt layer switches easy to detect.
                using (var test = new AudioPlayback()) {
                    foreach (var level in new[] {0.7f,-0.7f,0.7f}) {
                        var path = Path.Combine(dir.FullName,Guid.NewGuid()+".wav");
                        using (var w = new WaveFileWriter(path, test.WaveFormat))
                            for(int k=0;k<48000;k++) w.WriteSample(level);
                        test.Add(path);
                    }
                    var monitor = new AudioPlayback.MonitorFeed(test);
                    var samples = new byte[8*96+16];
                    float last = 0;
                    void AssertSignal(float expected) {
                        for(int k=0;k<6;k++) {
                            int n=monitor.Read(samples,8,96*8);
                            Check(n==96*8,"short device buffer");
                            for(int i=8;i<8+n;i+=8) {
                                float value = BitConverter.ToSingle(samples,i);
                                Check(value==BitConverter.ToSingle(samples,i+4),"stereo pairing");
                                Check(Math.Abs(value-last)<0.008f,"hard transition");
                                last=value;
                            }
                        }
                        Check(Math.Abs(last-expected)<0.0001f,"monitor level");
                    }
                    AssertSignal(.7f);
                    test.Volume = .5f;
                    AssertSignal(.35f);
                    test.Volume = 0;
                    AssertSignal(0);
                    var dry = new float[2];
                    test.Read(dry,0,2);
                    Check(dry[0]==.7f && dry[1]==.7f,"monitor volume affected export");
                    test.Volume = 1;
                    AssertSignal(.7f);
                    test.Selected=1;
                    AssertSignal(-.7f);
                    test.SetMix(true,[]);
                    AssertSignal(0);
                    test.SetMix(true,[0,2]);
                    AssertSignal(.99f);
                    test.SetMix(true,[]);
                    AssertSignal(0);
                    Console.WriteLine("Monitor transitions, mute and peak protection passed");
                }
                var x = Make("source",48000);
                var y = Make("stem",24000);
                using var player = new ComparisonPlayer();
                var one = ComparisonSource.DeFormer("one",x,ComparisonSource.Stems.ToDictionary(s=>s.Id,s=>y));
                var two = ComparisonSource.DeFormer("two",y,new Dictionary<string,string>{{"keys",x}});
                await player.SetSourcesAsync([one]);
                Check(player.LastError == null,player.LastError);
                player.Tracks.ApplyTemplate();
                player.Tracks.Measure(new Size(400,42));
                player.Tracks.Arrange(new Rect(0,0,400,42));
                var rail=(System.Windows.Controls.Primitives.Track)player.Tracks.Template.FindName("PART_Track",player.Tracks);
                Check(rail.Thumb.ActualWidth>=34 && rail.Thumb.ActualHeight>=36,"switch drag target");
                Check(player.Picker.Visibility == Visibility.Collapsed && player.Tracks.Maximum==12,"single");
                player.SelectDigit(System.Windows.Input.Key.NumPad5);
                Check(player.Tracks.Value==5,"numpad layer");
                player.SelectDigit(System.Windows.Input.Key.NumPad0);
                Check(player.CurrentTrack.Path==x && player.Tracks.Value==0,"numpad input");
                player.SelectDigit(System.Windows.Input.Key.D4);
                player.SelectDigit(System.Windows.Input.Key.D0);
                Check(player.CurrentTrack.Path==x && player.Tracks.Value==0,"top row input");
                for(int i=1;i<=12;i++)
                {
                    player.Tracks.Value=i;
                    Check(player.CurrentTrack.Label==ComparisonSource.Stems[i-1].Label,"label");
                }
                player.AppendSources([two]);
                Check(player.CurrentTrack.Label==ComparisonSource.Stems[11].Label && player.Sources.SelectedIndex==0,"live append reset playback");
                Check(player.Picker.Visibility==Visibility.Visible,"picker");
                player.Volume.Value=37;
                player.Sources.SelectedIndex=1;
                await player.Ready;
                Check(player.Volume.Value==37 && player.Volume.Orientation==System.Windows.Controls.Orientation.Vertical,"vertical volume");
                Check(player.CurrentTrack.Path==y && player.Tracks.Maximum==1,"source switch");
                player.Tracks.Value=1;
                Check(player.CurrentTrack.Label=="Keys","partial");
                using var bank = new AudioPlayback();
                bank.Add(x); bank.Add(y);
                // Reuse the same byte-backed output buffer like WaveOutEvent does.
                var output = new NAudio.Wave.SampleProviders.SampleToWaveProvider(bank);
                var block = new byte[7680];
                using (var wav = new WaveFileReader(x)) {
                    var expected = new byte[block.Length];
                    for(int i=0;i<20;i++) {
                        wav.ReadExactly(expected);
                        Check(output.Read(block,0,block.Length)==block.Length && block.SequenceEqual(expected),"stale samples in output buffer");
                    }
                    bank.SetMix(true,[]);
                    output.Read(block,0,block.Length);
                    Check(block.All(v=>v==0),"stale samples while muted");
                    bank.SetMix(true,[0,1]);
                    bank.Seek(.25);
                    output.Read(block,0,block.Length);
                    output.Read(block,0,block.Length);
                    Check(Math.Abs(BitConverter.ToSingle(block, 7672)-2*(12000+1919)/100000f)<1e-6,"mix block continuity");
                    bank.SetMix(false,[]);
                }
                float[] b = new float[8];
                bank.Seek(.25); bank.Selected=1; bank.Read(b,0,8);
                Check(Math.Abs(b[0]-.12)<.00001,"shared position");
                bank.Seek(.75); bank.Read(b,0,8);
                Check(b.All(v=>v==0),"short stem silence");
                bank.Seek(.25); bank.SetMix(true,[0,1]); bank.Read(b,0,8);
                Check(Math.Abs(b[0]-.24)<.00001,"layer sum");
                bank.SetMix(true,[]); bank.Read(b,0,8);
                Check(b.All(v=>v==0) && bank.Position>.25,"silent transport");
                bank.SetMix(false,[]);
                Check(player.Hints.Text.Contains("Switch layer") && player.Hints.Text.Contains("Original input"),"switch hints");
                player.Remix.IsChecked = true;
                Check(player.Hints.Text.Contains("Check layers") && !player.Hints.Text.Contains("Switch layer"), "remix hints");
                var layer = (CheckBox)((StackPanel)player.Layers.Children[1]).Children[0];
                layer.IsChecked = false;
                player.Single.IsChecked = true;
                Check(player.Hints.Text.Contains("Switch layer") && !player.Hints.Text.Contains("Check layers"),"restore switch hints");
                player.Loop.IsChecked = true;
                Check(player.Hints.Text.Contains("Turn loop off"),"loop hint");
                player.Loop.IsChecked = false;
                Check(player.Hints.Text.Contains("Turn loop on"),"loop hint restored");
                player.Remix.IsChecked = true;
                Check(layer.IsChecked==false && !player.Restart.IsEnabled,"persistent mix");
                void Remove(int slot) => ((Button)((StackPanel)player.Layers.Children[slot]).Children[1]).RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
                player.Sources.SelectedIndex=0;
                await player.Ready;
                player.Tracks.Value=3;
                Remove(1);
                Check(player.CurrentTrack.Label=="Bass" && player.Tracks.Value==2 && player.Tracks.Maximum==11,"reindex");
                Check(!player.ActiveLayers().Contains(1) && player.ActiveLayers().Contains(3),"export mapping");
                Remove(2);
                Check(player.CurrentTrack.Path==x && player.Tracks.Value==0,"selected layer removal");
                player.Single.IsChecked=true;
                player.Tracks.Value=1;
                Check(player.CurrentTrack.Label=="Drums","switch after removal");
                player.Remix.IsChecked=true;
                player.Sources.SelectedIndex=1;
                await player.Ready;
                Check(player.Tracks.Maximum==1,"independent removals");
                player.Sources.SelectedIndex=0;
                await player.Ready;
                Check(player.Tracks.Maximum==10,"remember removal for source");
                player.Restore.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
                Check(player.Tracks.Maximum==12 && player.Layers.Children.Count==13,"restore");
                bank.Restart=true; bank.Selected=0;
                Check(bank.Position==0,"restart");
                bank.Loop=true; bank.Seek(47998.1/48000); bank.Read(b,0,8);
                Check(b[0]>.47 && b[4]==0 && b[6]>0,"loop");
                if(args.Length>0)
                {
                    player.FFmpegPath=args[0];
                    await player.SetSourcesAsync([ComparisonSource.DeFormer("pcm",Make("mono",44100,true),new Dictionary<string,string>())]);
                    Check(player.LastError==null,player.LastError);
                    Check(player.Timeline.Maximum==1,"decode duration");
                    await player.SetSourcesAsync([]);
                    Check(Preview.Used==0,"released previous session RAM");
                    var budget=Preview.Budget;
                    foreach(long cap in new long[]{0,budget}){
                        Preview.Budget=cap;
                        using var decoded=new Session();
                        await decoded.Load([new("a",Make("parallelA"+cap,44100,true)),new("b",Make("parallelB"+cap,44100,true))],args[0],CancellationToken.None);
                        using var snapshot=decoded.Snapshot([0]);
                        decoded.Audio.Seek(.25);decoded.Audio.Read(b,0,8);
                        float sample=b[0];
                        decoded.Dispose();
                        snapshot.Seek(.25);snapshot.Read(b,0,8);
                        Check(Math.Abs(sample-b[0])<0.00001,"decoded snapshot lifetime");
                    }
                    Check(Preview.Used==0,"released decoded snapshots");
                    using var session = new Session();
                    await session.Load([new("input",x),new("layer",y)],args[0],CancellationToken.None);
                    foreach(var ext in MixExport.Formats.Keys) {
                        using var mix = session.Snapshot([0,1]);
                        string path = Path.Combine(dir.FullName,"mix"+ext);
                        await MixExport.Write(mix,args[0],path,CancellationToken.None);
                        Check(new FileInfo(path).Length>100,"export "+ext);
                        if(ext==".wav") {
                            using var verify = new AudioPlayback();
                            verify.Add(path); verify.Seek(.25); verify.Read(b,0,8);
                            Check(verify.Duration==1 && Math.Abs(b[0]-.24)<.00001,"exported samples");
                        }
                        Console.WriteLine("Verified "+ext);
                    }
                    Console.WriteLine("FFmpeg passed");
                }
                await player.SetSourcesAsync([]);
                Check(!player.Controls.IsEnabled && player.Hints.Visibility==Visibility.Collapsed,"empty");
                Console.WriteLine("All checks passed");
                app.Shutdown(0);
            }
            catch(Exception e) { Console.Error.WriteLine(e); app.Shutdown(1); }
            finally { dir.Delete(true); }
        };
        return app.Run();
    }
}
