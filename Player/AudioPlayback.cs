using System.IO;
using NAudio.CoreAudioApi;
using NAudio.Wave;

namespace StemComparison;

// The realtime monitor and offline export share the same stereo timeline.
internal sealed class AudioPlayback : ISampleProvider, IDisposable
{
    readonly object sync = new();
    readonly List<WaveStream> bank = [];
    byte[] pcm = [];
    IWavePlayer? device;
    long seekGeneration;
    bool pausedSeek;
    volatile float volume = 1f;
    public float Volume { get => volume; set => volume = Math.Clamp(value, 0f, 1f); }
    long position, longest;
    int selected;
    bool restart, loop, mixing;
    int[] active = [];
    float[] scratch = [];

    public void SetMix(bool enabled, int[] layers)
    {
        lock(sync)
        {
            if (layers.Any(i => i < 0 || i >= bank.Count)) throw new ArgumentOutOfRangeException(nameof(layers));
            active = layers.Distinct().ToArray();
            mixing = enabled;
        }
    }

    public WaveFormat WaveFormat { get; } = WaveFormat.CreateIeeeFloatWaveFormat(48000, 2);
    public bool Playing => device?.PlaybackState == PlaybackState.Playing;
    public bool Loop { get { lock(sync) return loop; } set { lock(sync) loop = value; } }
    public bool Restart { get { lock(sync) return restart; } set { lock(sync) restart = value; } }
    long Length => bank.Count == 0 ? 0 : restart && !mixing ? bank[selected].Length : longest;
    public double Duration { get { lock(sync) return Length / 384000d; } }
    public double Position { get { lock(sync) return position / 384000d; } }
    public int Selected
    {
        get { lock(sync) return selected; }
        set
        {
            lock(sync)
            {
                if (value < 0 || value >= bank.Count) throw new ArgumentOutOfRangeException(nameof(value));
                if (restart && !mixing && selected != value) MoveTo(0);
                selected = value;
            }
        }
    }

    public void Add(string path, bool raw = false)
    {
        Add(raw ? new RawReader(File.OpenRead(path)) : new WaveFileReader(path));
    }
    sealed class RawReader:RawSourceWaveStream{
        readonly Stream source;
        public RawReader(Stream input):base(input,WaveFormat.CreateIeeeFloatWaveFormat(48000,2)){source=input;}
        protected override void Dispose(bool disposing){
            try{base.Dispose(disposing);}finally{if(disposing)source.Dispose();}
        }
    }
    internal void Add(WaveStream reader){
        try
        {
            var f = reader.WaveFormat;
            if (f is WaveFormatExtensible ext) f = ext.ToStandardWaveFormat();
            if (f.SampleRate != 48000 || f.Channels != 2 || f.Encoding != WaveFormatEncoding.IeeeFloat ||
                f.BitsPerSample != 32 || reader.Length == 0 || reader.Length % 8 != 0)
                throw new InvalidDataException("Expected a nonempty 48 kHz stereo float32 WAV.");

            bank.Add(reader);
            longest = Math.Max(longest, reader.Length);
        }
        catch { reader.Dispose(); throw; }
    }

    public void Seek(double seconds)
    {
        lock(sync) MoveTo(Math.Clamp((long)(seconds * 48000) * 8, 0, Length));
    }

    void MoveTo(long target)
    {
        position = target;
        seekGeneration++;
        if (device?.PlaybackState == PlaybackState.Paused) pausedSeek = true;
    }

    public void Toggle()
    {
        if (Playing) { device!.Pause(); return; }
        if (device?.PlaybackState == PlaybackState.Paused && !pausedSeek) {
            device.Play();
            return;
        }
        device?.Dispose();
        device = null;
        pausedSeek = false;
        lock(sync) if (position >= Length) MoveTo(0);
        var feed = new MonitorFeed(this);
        try {
            // Shared, event-driven output follows the Windows audio clock.
            device = new WasapiOut(AudioClientShareMode.Shared, true, 100);
            device.Init(feed);
        }
        catch (Exception ex) when (ex is System.Runtime.InteropServices.COMException
                                  or NotSupportedException or ArgumentException) {
            device?.Dispose();
            // Give legacy drivers more time than two 20 ms buffers allow.
            device = new WaveOutEvent { DesiredLatency = 180, NumberOfBuffers = 4 };
            device.Init(feed);
        }
        device.Play();
    }

    // Only the monitor applies click suppression and peak protection. The export
    // path still reads the complete selection, without any transition envelope.
    internal sealed class MonitorFeed(AudioPlayback source) : IWaveProvider
    {
        public WaveFormat WaveFormat => source.WaveFormat;
        readonly float[] gains = new float[source.bank.Count];
        float[] block = new float[9600];
        long generation = source.seekGeneration;
        float gain = 1f;
        float level = source.Volume;
        float left, right, deltaL, deltaR;
        int settling;
        const int Fade = 240; // 5 ms at 48 kHz

        public int Read(byte[] buffer, int offset, int count)
        {
            int samples = count / sizeof(float);
            if (block.Length < samples) block = new float[samples];
            int read = source.Render(block, 0, samples, this);
            Buffer.BlockCopy(block, 0, buffer, offset, read * sizeof(float));
            return read * sizeof(float);
        }

        internal bool Audible(int layer) => gains[layer] > 0;
        internal void AddLayer(int layer, bool enabled, float[] input, int offset, int n)
        {
            float g = gains[layer];
            float target = enabled ? 1f : 0f;
            int k = 0;
            while (g != target && k < n) {
                g = Math.Clamp(g + (enabled ? 1f : -1f) / Fade, 0f, 1f);
                block[offset+k] += g * input[k];
                block[offset+k+1] += g * input[k+1];
                k += 2;
            }
            gains[layer] = g;
            if (enabled)
                for (; k<n; k++) block[offset+k] += input[k];
        }

        internal void FinishBlock(int offset, int count, long nextGeneration)
        {
            if (generation != nextGeneration) {
                // Smooth a seek, loop or restart without moving the playhead.
                generation = nextGeneration;
                deltaL = left - block[offset];
                deltaR = right - block[offset+1];
                settling = Fade;
            }
            float target = source.Volume;
            for (int i=offset; i<offset+count; i+=2) {
                float l = block[i], r = block[i+1];
                if (settling > 0) {
                    float t = (float)settling-- / Fade;
                    l += deltaL*t;
                    r += deltaR*t;
                }
                // Linked peak protection avoids hard clipping when layers sum
                // above full scale. Restore unity smoothly as the peak passes.
                float peak = Math.Max(Math.Abs(l),Math.Abs(r));
                gain += (1f - gain) * 0.0002f;
                if (peak * gain > 0.99f) gain = 0.99f / peak;
                // Slew both channels together over a few milliseconds to avoid clicks.
                level += Math.Clamp(target - level, -1f / Fade, 1f / Fade);
                left = l * gain;
                right = r * gain;
                block[i] = left * level;
                block[i+1] = right * level;
            }
        }
    }

    public int Read(float[] buffer, int offset, int count) => Render(buffer, offset, count, null);

    int Render(float[] buffer, int offset, int count, MonitorFeed? monitor)
    {
        lock(sync)
        {
            int total = 0;
            while (total < count && Length > 0)
            {
                if (position >= Length)
                {
                    if (!loop) break;
                    position = 0;
                    seekGeneration++;
                }
                int requested = (int)Math.Min(count - total, (Length - position) / sizeof(float));
                // NAudio can pass a float view of a byte-backed WaveBuffer.
                // Array.Clear uses the backing element size, leaving stale samples
                // in three quarters of a reused output block. Use typed stores.
                for (int k = 0; k < requested; k++) buffer[offset + total + k] = 0f;
                if (scratch.Length < requested) scratch = new float[requested];
                for (int layer = 0; layer < bank.Count; layer++)
                {
                    bool enabled = mixing ? Array.IndexOf(active,layer)>=0 : layer==selected;
                    if (!enabled && (monitor == null || !monitor.Audible(layer))) continue;
                    var reader = bank[layer];
                    if (position >= reader.Length) continue;
                    if (reader.Position != position) reader.Position = position;
                    // All bank sources are already stereo IEEE float32. Keep bytes and
                    // sample counts separate and consume exactly one block per layer.
                    int bytes = (int)Math.Min(requested * sizeof(float), reader.Length - position);
                    if (pcm.Length < bytes) pcm = new byte[bytes];
                    reader.ReadExactly(pcm, 0, bytes);
                    Buffer.BlockCopy(pcm, 0, scratch, 0, bytes);
                    int n = bytes / sizeof(float);
                    if (monitor != null)
                        monitor.AddLayer(layer, enabled, scratch, offset + total, n);
                    else
                        for (int k = 0; k < n; k++) buffer[offset + total + k] += scratch[k];
                }
                if (monitor != null)
                    monitor.FinishBlock(offset + total, requested, seekGeneration);
                else if (mixing)
                    for (int k = offset + total; k < offset + total + requested; k++)
                        buffer[k] = Math.Clamp(buffer[k], -1f, 1f);
                position += requested * sizeof(float);
                total += requested;
            }
            return total;
        }
    }

    public void Dispose()
    {
        device?.Dispose();
        device = null;
        lock(sync)
        {
            foreach (var reader in bank) reader.Dispose();
            bank.Clear();

        }
    }
}
