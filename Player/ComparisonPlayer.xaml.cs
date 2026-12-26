using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Threading;

namespace StemComparison;

public partial class ComparisonPlayer : UserControl, IDisposable
{
    readonly DispatcherTimer timer = new() { Interval = TimeSpan.FromMilliseconds(80) };
    Session? session;
    CancellationTokenSource? loading;
    ComparisonTrack[] tracks = [];
    bool updating, disposed;
    AudioPlayback? Audio => session?.Audio;
    public string? FFmpegPath { get; set; }
    public Task Ready { get; private set; } = Task.CompletedTask;
    public string? LastError { get; private set; }
    public ComparisonTrack? CurrentTrack => Audio is { } a ? tracks[a.Selected] : null;

    public Dictionary<string,bool> Choices { get; set; } = new();
    public event Action? ChoicesChanged;
    bool building;

    // Slider positions are compact. Audio and export retain their original bank indices.
    readonly Dictionary<int,HashSet<int>> removed = new();
    readonly List<CheckBox> boxes = new();
    int[] visible = [];
    HashSet<int> HiddenLayers => removed[Sources.SelectedIndex];
    internal int[] ActiveLayers() => visible.Where((id,i)=>boxes[i].IsChecked==true).ToArray();

    void RestoreLayers(object sender, RoutedEventArgs e)
    {
        HiddenLayers.Clear();
        BuildLayers();
    }

    void BuildLayers()
    {
        building = true;
        boxes.Clear();
        Layers.Children.Clear();
        var audio = Audio!;
        visible = Enumerable.Range(0,tracks.Length).Where(i=>!HiddenLayers.Contains(i)).ToArray();
        if (!visible.Contains(audio.Selected)) audio.Selected = visible[0];
        Tracks.Maximum = visible.Length-1;
        Tracks.Value = Array.IndexOf(visible,audio.Selected);
        Tracks.IsEnabled = visible.Length>1;
        Tracks.ToolTip = string.Join("\n", visible.Select((id,pos)=>$"{pos}   {tracks[id].Label}"));
        Restore.Visibility = HiddenLayers.Count>0 ? Visibility.Visible : Visibility.Collapsed;
        foreach (int i in visible)
        {
            string key = i == 0 ? "$input" : tracks[i].Label;
            var box = new CheckBox {
                Content = tracks[i].Label, Tag = key, ToolTip = tracks[i].Path,
                Foreground = System.Windows.Media.Brushes.White,
                Margin = new Thickness(0,4,8,5),
                IsChecked = Choices.GetValueOrDefault(key, i > 0)
            };
            box.Checked += LayerChanged;
            box.Unchecked += LayerChanged;
            boxes.Add(box);
            var row = new StackPanel { Orientation=Orientation.Horizontal };
            row.Children.Add(box);
            if (visible.Length > 1) {
                var remove = new Button {
                    Style=(Style)Mixer.FindResource("RemoveLayer"),
                    ToolTip=$"Remove {tracks[i].Label} from Remix and Switch for this source"
                };
                System.Windows.Automation.AutomationProperties.SetName(remove,$"Remove {tracks[i].Label}");
                remove.Click += (_,_) => {
                    if (IsExporting || Audio == null) return;
                    HiddenLayers.Add(i);
                    BuildLayers();
                };
                row.Children.Add(remove);
            }
            Layers.Children.Add(row);
        }
        building = false;
        ShowTrack();
        ApplyMode();
    }

    void LayerChanged(object sender, RoutedEventArgs e)
    {
        if (building) return;
        SaveLayers();
    }
    void SaveLayers()
    {
        foreach (var box in boxes) Choices[(string)box.Tag] = box.IsChecked == true;
        ApplyMode();
        ChoicesChanged?.Invoke();
    }
    void Preset(bool stems)
    {
        building = true;
        foreach (var box in boxes) box.IsChecked = stems && (string)box.Tag != "$input";
        building = false;
        SaveLayers();
    }
    void AllStems(object sender, RoutedEventArgs e) => Preset(true);
    void MuteAll(object sender, RoutedEventArgs e) => Preset(false);
    void ModeChanged(object sender, RoutedEventArgs e) { if (Audio != null) ApplyMode(); }
    void ApplyMode()
    {
        if (Audio is not { } a) return;
        bool mix = Remix.IsChecked == true;
        int[] active = ActiveLayers();
        a.SetMix(mix, active);
        Selector.Visibility = mix ? Visibility.Collapsed : Visibility.Visible;
        Mixer.Visibility = mix ? Visibility.Visible : Visibility.Collapsed;
        Restart.Visibility = mix ? Visibility.Collapsed : Visibility.Visible;
        Restart.IsEnabled = !mix;
        Export.Visibility = Mixer.Visibility;
        Export.IsEnabled = active.Length > 0;
        Export.Content = "Export remix…";
        Count.Text = active.Length == 0 ? "Muted" : $"{active.Length} of {visible.Length} layers enabled";
        FilePath.Text = mix ? "Checked layers are remembered across sources. Export saves the full track." : Path.GetFullPath(CurrentTrack!.Path);
        Refresh();
    }

    CancellationTokenSource? exporting;
    public bool IsExporting => exporting != null;
    async void ExportClick(object sender, RoutedEventArgs e)
    {
        if (exporting != null) { exporting.Cancel(); return; }
        if (session == null || FFmpegPath == null) return;
        var extensions = tracks.Select(t=>Path.GetExtension(t.Path).ToLowerInvariant())
            .Where(MixExport.Formats.ContainsKey).Distinct().ToList();
        if (extensions.Count == 0) extensions.Add(".wav");
        var save = new Microsoft.Win32.SaveFileDialog {
            Title="Export full remix", OverwritePrompt=true, AddExtension=true,
            FileName=Path.GetFileNameWithoutExtension(tracks[0].Path)+" - Remix",
            InitialDirectory=Path.GetDirectoryName(tracks[^1].Path),
            Filter=string.Join("|",extensions.Select(ext=>$"{ext[1..].ToUpperInvariant()} audio|*{ext}"))
        };
        if (save.ShowDialog(Window.GetWindow(this)) != true) return;
        try {
            if (!extensions.Contains(Path.GetExtension(save.FileName).ToLowerInvariant()))
                throw new IOException("Choose one of the listed audio formats.");
            if (Sources.Items.Cast<ComparisonSource>().SelectMany(s=>s.Tracks.Prepend(s.Input))
                .Any(t=>string.Equals(Path.GetFullPath(t.Path),save.FileName,StringComparison.OrdinalIgnoreCase)))
                throw new IOException("Choose a different name to protect the input and stems.");
            var active = ActiveLayers();
            using var bank = session.Snapshot(active);
            using var cts = new CancellationTokenSource();
            exporting = cts;
            Sources.IsEnabled = Single.IsEnabled = Mixer.IsEnabled = false;
            Export.Content = "Cancel export";
            Status.Visibility = Visibility.Visible;
            Status.Text = "Exporting full remix…";
            await Task.Run(()=>MixExport.Write(bank,FFmpegPath,save.FileName,cts.Token));
            Status.Text = "Saved " + save.FileName;
        } catch (OperationCanceledException) { Status.Text="Export cancelled."; }
        catch (Exception ex) { Status.Visibility=Visibility.Visible; Status.Text=ex.Message; }
        finally {
            exporting=null;
            Sources.IsEnabled = Single.IsEnabled = Mixer.IsEnabled = true;
            Export.Content = "Export remix…";
        }
    }

    public ComparisonPlayer()
    {
        InitializeComponent();
        Volume.ValueChanged += (_,_) => {
            if (Audio is { } audio) audio.Volume = (float)(Volume.Value / 100);
        };
        timer.Tick += (_,_) => Refresh();
        Unloaded += (_,_) => Clear();
        Loaded += (_,_) => { if (!disposed && Sources.SelectedItem != null && session == null && loading == null) Ready = Activate(); };
    }

    readonly System.Collections.ObjectModel.ObservableCollection<ComparisonSource> batch = new();

    public void AppendSources(IEnumerable<ComparisonSource> additions)
    {
        VerifyAccess();
        foreach (var source in additions) batch.Add(source);
        Picker.Visibility = batch.Count > 1 ? Visibility.Visible : Visibility.Collapsed;
    }

    public Task SetSourcesAsync(IEnumerable<ComparisonSource> sources)
    {
        VerifyAccess();
        ObjectDisposedException.ThrowIf(disposed, this);
        var list = sources.ToArray();
        updating = true;
        removed.Clear();
        batch.Clear();
        Sources.ItemsSource = batch;
        AppendSources(list);
        Sources.SelectedIndex = list.Length == 0 ? -1 : 0;
        Picker.Visibility = list.Length > 1 ? Visibility.Visible : Visibility.Collapsed;
        updating = false;
        return Ready = Activate();
    }

    void SourceChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!updating && !disposed) Ready = Activate();
    }

    void Clear()
    {
        loading?.Cancel();
        loading = null;
        timer.Stop();
        session?.Dispose();
        session = null;
        Hints.Visibility = Visibility.Collapsed;
        Controls.IsEnabled = false;
        Label.Text = FilePath.Text = "";
        Play.Content = "▶ Play";
        Timeline.Value = 0;
        Clock.Text = "00:00 / 00:00";
    }

    async Task Activate()
    {
        Clear();
        LastError = null;
        Status.Visibility = Visibility.Visible;
        if (Sources.SelectedItem is not ComparisonSource source) { Status.Text = "No source loaded"; return; }
        Status.Text = "Preparing tracks…";
        using var cts = new CancellationTokenSource();
        loading = cts;
        var pending = new Session();
        try
        {
            ComparisonTrack[] group = [source.Input, ..source.Tracks];
            var exe = FFmpegPath;
            await Task.Run(() => pending.Load(group, exe, cts.Token));
            cts.Token.ThrowIfCancellationRequested();
            tracks = group;
            removed.TryAdd(Sources.SelectedIndex,new HashSet<int>());
            session = pending;
            pending.Audio.Volume = (float)(Volume.Value / 100);
            BuildLayers();
            Options(this,new());
            Controls.IsEnabled = true;
            Hints.Visibility = Visibility.Visible;
            Status.Visibility = Visibility.Collapsed;
            timer.Start();
            Refresh();
        }
        catch (OperationCanceledException) when (cts.IsCancellationRequested) {}
        catch (Exception ex)
        {
            if (!cts.IsCancellationRequested) { session = null; Status.Text = LastError = ex.Message; }
        }
        finally
        {
            if (loading == cts) loading = null;
            if (session != pending) pending.Dispose();
        }
    }

    void Options(object sender, RoutedEventArgs e)
    {
        if (Audio is not { } a) return;
        a.Loop = Loop.IsChecked == true;
        a.Restart = Restart.IsChecked == true;
        Refresh();
    }

    void Switch(object sender, RoutedPropertyChangedEventArgs<double> e)
    {
        if (Audio is not { } a) return;
        if (building) return;
        a.Selected = visible[(int)Math.Round(e.NewValue)];
        ShowTrack();
        Refresh();
    }

    void ShowTrack()
    {
        var t = CurrentTrack!;
        Label.Text = t.Label;
        FilePath.Text = Path.GetFullPath(t.Path);
    }

    void Seek(object sender, RoutedPropertyChangedEventArgs<double> e)
    {
        if (!updating) Audio?.Seek(e.NewValue);
    }

    static string Time(double seconds) => $"{(int)(seconds/60):00}:{(int)seconds%60:00}";
    void Refresh()
    {
        if (Audio is not { } a) return;
        updating = true;
        Timeline.Maximum = a.Duration;
        if (!Timeline.IsMouseCaptureWithin) Timeline.Value = a.Position;
        Clock.Text = $"{Time(Timeline.Value)} / {Time(a.Duration)}";
        bool playing = a.Playing;
        Play.Content = playing ? "Ⅱ Pause" : "▶ Play";
        string transport = $"Space   {(playing ? "Pause" : "Play")}      L   {(a.Loop ? "Turn loop off" : "Turn loop on")}";
        string action = Remix.IsChecked == true
            ? IsExporting ? "Export in progress   ·   Cancel export to edit layers"
              : "Check layers to play together   ·   All stems leaves the input off"
            : visible.Length < 2 ? "One layer available"
              : $"←  →   {(a.Restart ? "Switch and restart" : "Switch layer")}      0   {(visible[0]==0 ? "Original input" : tracks[visible[0]].Label)}";
        Hints.Text = $"{transport}      {action}";
        updating = false;
    }

    void Toggle(object sender, RoutedEventArgs e)
    {
        try { Audio?.Toggle(); Refresh(); }
        catch (Exception ex) { Status.Text = LastError = ex.Message; Status.Visibility = Visibility.Visible; }
    }

    internal void SelectDigit(Key key){
        int index=key switch{
            >= Key.D0 and <= Key.D9 => key-Key.D0,
            >= Key.NumPad0 and <= Key.NumPad9 => key-Key.NumPad0,
            _ => -1
        };
        if(index>=0 && index<=Tracks.Maximum)Tracks.Value=index;
    }
    void Shortcut(object sender, KeyEventArgs e)
    {
        if (Audio == null || Keyboard.Modifiers != ModifierKeys.None || Sources.IsDropDownOpen) return;
        if (Volume.IsKeyboardFocusWithin && e.Key is Key.Left or Key.Right) return;
        if (Remix.IsChecked == true && e.Key != Key.Space && e.Key != Key.L) return;
        if (Sources.IsKeyboardFocusWithin && e.Key is Key.Left or Key.Right or Key.Space) return;
        switch (e.Key)
        {
            case Key.Space: if (!e.IsRepeat) Toggle(this,e); break;
            case Key.L: if (!e.IsRepeat) Loop.IsChecked = !Loop.IsChecked; break;
            case Key.Left: Tracks.Value = Math.Max(0,Tracks.Value-1); break;
            case Key.Right: Tracks.Value = Math.Min(Tracks.Maximum,Tracks.Value+1); break;
            case >= Key.D0 and <= Key.D9:
            case >= Key.NumPad0 and <= Key.NumPad9:
                SelectDigit(e.Key);
                break;
            default: return;
        }
        e.Handled = true;
    }

    public void Dispose() { disposed = true; Clear(); IsEnabled = false; }
}
