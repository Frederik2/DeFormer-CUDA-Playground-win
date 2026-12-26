using System.IO;
using System.Text.Json;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using StemComparison;

class Program
{
    static readonly string Root = Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, ".."));
    static readonly string Sessions = Path.Combine(Root, "Comparisons");
    static readonly string Settings = Path.Combine(Root,"player-layers.json");

    static ComparisonSource[] ReadBatch(string file)
    {
        using var stream = new FileStream(file, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        using var reader = new StreamReader(stream);
        var lines = reader.ReadToEnd().Split('\n',StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        if (lines.Length == 0) throw new InvalidDataException("Empty comparison.");
        return lines.Select(line => {
            var fields = line.Split('\t');
            if (fields.Length < 3 || fields.Length % 2 == 0) throw new InvalidDataException("Invalid comparison file.");
            var stems = new Dictionary<string,string>();
            for (int i=1;i<fields.Length;i+=2) stems.Add(fields[i],fields[i+1]);
            return ComparisonSource.DeFormer(Path.GetFileName(fields[0]),fields[0],stems);
        }).ToArray();
    }

    [STAThread] static int Main(string[] args)
    {
        var app = new Application();
        using var player = new ComparisonPlayer();
        var status = new TextBlock { Foreground=Brushes.LightGray, VerticalAlignment=VerticalAlignment.Center,
            Margin=new Thickness(14,0,0,0), TextTrimming=TextTrimming.CharacterEllipsis };
        try {
            if (File.Exists(Settings)) player.Choices = JsonSerializer.Deserialize<Dictionary<string,bool>>(File.ReadAllText(Settings)) ?? new();
        } catch (Exception ex) { status.Text = ex.Message; }
        player.ChoicesChanged += () => {
            try { File.WriteAllText(Settings, JsonSerializer.Serialize(player.Choices)); }
            catch(Exception ex) { status.Text = ex.Message; }
        };
        var window = new Window { Title="DeFormer  /  Comparison player", Width=770, MinWidth=660, Height=610, MinHeight=400,
            Background=new SolidColorBrush(Color.FromRgb(15,18,25)),WindowStartupLocation=WindowStartupLocation.CenterScreen };
        var layout = new StackPanel { Margin=new Thickness(20) };
        var row = new DockPanel { Margin=new Thickness(0,0,0,14) };
        var open = new Button { Content="Open comparison…", Padding=new Thickness(12,6,12,6) };
        row.Children.Add(open); row.Children.Add(status); layout.Children.Add(row); layout.Children.Add(player);
        window.Content = new ScrollViewer { Content=layout, VerticalScrollBarVisibility=ScrollBarVisibility.Auto };
        string? watching = null;
        int known = 0;
        long size = 0;
        var refresh = new System.Windows.Threading.DispatcherTimer { Interval = TimeSpan.FromSeconds(1) };
        refresh.Tick += (_,_) => {
            if (watching == null) return;
            try {
                long length = new FileInfo(watching).Length;
                if (length == size) return;
                var updated = ReadBatch(watching);
                if (updated.Length > known) {
                    player.AppendSources(updated.Skip(known));
                    known = updated.Length;
                    status.Text = $"{known} sources ready";
                }
                size = length;
            } catch (IOException) { /* Retry after a temporarily unavailable file. */ }
              catch (UnauthorizedAccessException) { watching = null; }
              catch (ArgumentException) { watching = null; }
              catch (InvalidDataException) { watching = null; }
        };
        refresh.Start();
        using var lifetime=new CancellationTokenSource();
        window.Closed += (_,_) => {refresh.Stop();lifetime.Cancel();};
        async Task<string> Resolve(){
            var cli=Path.Combine(Root,"deformer.exe");
            if(!File.Exists(cli) && File.Exists(Path.Combine(Root,"ffmpeg.exe")))return Path.Combine(Root,"ffmpeg.exe");
            var info=new System.Diagnostics.ProcessStartInfo(cli,"--resolve-ffmpeg"){
                UseShellExecute=false,CreateNoWindow=true,RedirectStandardOutput=true,RedirectStandardError=true,
                StandardOutputEncoding=System.Text.Encoding.UTF8,StandardErrorEncoding=System.Text.Encoding.UTF8
            };
            using var process=System.Diagnostics.Process.Start(info)!;
            using var reg=lifetime.Token.Register(()=>{try{process.Kill(true);}catch{}});
            var output=process.StandardOutput.ReadToEndAsync();
            string last="FFmpeg setup failed";
            while(await process.StandardError.ReadLineAsync() is string line)
                if(line.Length>0)status.Text=last=line;
            await process.WaitForExitAsync(lifetime.Token);
            if(process.ExitCode!=0)throw new IOException(last);
            return (await output).Trim();
        }
        async Task Load(string file) {
            try {
                open.IsEnabled=false;
                var sources = ReadBatch(file);
                status.Text="Checking FFmpeg…";
                player.FFmpegPath??=await Resolve();
                lifetime.Token.ThrowIfCancellationRequested();
                watching = file;
                known = sources.Length;
                size = 0;
                status.Text = $"{sources.Length} source(s)   ·   {Path.GetFileName(sources[0].Input.Path)}";
                await player.SetSourcesAsync(sources);
                player.Focus();
            } catch(Exception ex) { status.Text = ex.Message; }
            finally {open.IsEnabled=true;}
        }
        open.Click += async (_,_) => {
            if (player.IsExporting) return;
            var picker = new Microsoft.Win32.OpenFileDialog { Filter="DeFormer comparison|*.dfcompare", InitialDirectory=Sessions };
            if (picker.ShowDialog(window)==true) await Load(picker.FileName);
        };
        bool check = args.Length==2 && args[0]=="--check";
        window.Loaded += async (_,_) => {
            if (args.Length>0) await Load(args[^1]);
            else status.Text="Separate tracks in DeFormer, then open a comparison.";
            if (check) app.Shutdown(player.CurrentTrack!=null && player.LastError==null ? 0 : 1);
        };
        window.Closing += (_,e) => {
            if (player.IsExporting) {
                e.Cancel = true;
                MessageBox.Show(window,"Finish or cancel the remix export before closing.","Export in progress");
            }
        };
        return app.Run(window);
    }
}
