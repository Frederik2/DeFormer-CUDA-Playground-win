using System.IO;
using NAudio.Wave;

namespace StemComparison;

// Each track owns its reader across audio-bank rebuilds.
internal sealed class Preview : Stream {
    const int Block=1024*1024;
    internal static long Budget=Math.Min(3L<<30,GC.GetGCMemoryInfo().TotalAvailableMemoryBytes/8);
    static long used;
    internal static long Used=>used;
    readonly List<byte[]> blocks=[];
    FileStream? spill;
    long size,pos;
    internal bool OnDisk=>spill!=null;
    public override long Length=>size;
    public override long Position {get=>pos;set=>pos=value>=0?value:throw new ArgumentOutOfRangeException();}
    public override bool CanRead=>true;
    public override bool CanSeek=>true;
    public override bool CanWrite=>true;
    public override long Seek(long n,SeekOrigin origin)=>Position=origin switch{SeekOrigin.Begin=>n,SeekOrigin.Current=>pos+n,_=>size+n};
    public override void Flush()=>spill?.Flush();
    public override void SetLength(long value)=>throw new NotSupportedException();
    static void CheckDisk(){
        var drive=new DriveInfo(Path.GetPathRoot(Path.GetTempPath())!);
        if(drive.AvailableFreeSpace<512L*Block)throw new IOException($"Low temporary space on {drive.Name} ({drive.AvailableFreeSpace/Block} MiB free). Clear layers or free disk space, then retry.");
    }
    void Allocate(){
        var info=GC.GetGCMemoryInfo();
        if(Interlocked.Add(ref used,Block)<=Budget && info.MemoryLoadBytes<info.HighMemoryLoadThresholdBytes*0.85){
            try{blocks.Add(GC.AllocateUninitializedArray<byte>(Block));return;}
            catch{Interlocked.Add(ref used,-Block);throw;}
        }
        Interlocked.Add(ref used,-Block);
        CheckDisk();
        spill=new FileStream(Path.Combine(Path.GetTempPath(),"PLAYground-"+Guid.NewGuid().ToString("N")+".f32"),FileMode.CreateNew,FileAccess.ReadWrite,FileShare.None,65536,FileOptions.DeleteOnClose);
    }
    public override void Write(byte[] data,int offset,int count){
        if(pos!=size)throw new InvalidOperationException();
        while(count>0){
            if(size==blocks.Count*(long)Block && spill==null)Allocate();
            int n=Math.Min(count,Block-(int)(size%Block));
            if(spill!=null){
                if(size%(16L*Block)==0)CheckDisk();
                spill.Write(data,offset,n);
            }else Buffer.BlockCopy(data,offset,blocks[^1],(int)(size%Block),n);
            pos=size+=n;offset+=n;count-=n;
        }
    }
    public override int Read(byte[] data,int offset,int count){
        int total=0;
        while(count>0 && pos<size){
            long ram=blocks.Count*(long)Block;
            int n=(int)Math.Min(Math.Min(count,Block-pos%Block),size-pos);
            if(pos>=ram){
                if(spill!.Position!=pos-ram)spill.Position=pos-ram;
                spill.ReadExactly(data,offset,n);
            }else Buffer.BlockCopy(blocks[(int)(pos/Block)],(int)(pos%Block),data,offset,n);
            pos+=n;offset+=n;total+=n;count-=n;
        }
        return total;
    }
    // Export and playback share immutable samples but have independent playheads.
    int references=1;
    public void Release(){if(Interlocked.Decrement(ref references)==0)Dispose();}
    public WaveStream Open(){
        Interlocked.Increment(ref references);
        return new Cursor(this);
    }
    sealed class Cursor(Preview source):WaveStream{
        bool closed;
        public override WaveFormat WaveFormat{get;}=WaveFormat.CreateIeeeFloatWaveFormat(48000,2);
        public override long Length=>source.Length;
        public override long Position{get;set;}
        public override int Read(byte[] data,int offset,int count){
            lock(source){
                source.Position=Position;
                int n=source.Read(data,offset,count);
                Position+=n;
                return n;
            }
        }
        protected override void Dispose(bool disposing){
            if(disposing && !closed){ closed=true;source.Release(); }
            base.Dispose(disposing);
        }
    }
    protected override void Dispose(bool disposing){
        if(disposing){
            Interlocked.Add(ref used,-blocks.Count*(long)Block);
            blocks.Clear();
            spill?.Dispose();
        }
        base.Dispose(disposing);
    }
}
