using System;
using System.IO;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
public static class DFIcon {
 public static void Generate(string root) {
 int[] sizes = {16,20,24,32,40,48,64,128,256};
 using(var file = new BinaryWriter(File.Create(Path.Combine(root,"DF.ico")))){
 file.Write((ushort)0); file.Write((ushort)1); file.Write((ushort)sizes.Length);
 int offset=6+16*sizes.Length;
 var images=new byte[sizes.Length][];
 for(int i=0;i<sizes.Length;i++){
 int n=sizes[i];
 using(var bmp=new Bitmap(n,n,PixelFormat.Format32bppArgb)){
 using(var g=Graphics.FromImage(bmp)){
 g.SmoothingMode=SmoothingMode.AntiAlias; g.PixelOffsetMode=PixelOffsetMode.Half;
 g.ScaleTransform(n/64f,n/64f);
 using(var tile=new GraphicsPath()){
 foreach(var pt in new[]{new Point(0,0),new Point(38,0),new Point(38,38),new Point(0,38)})
 tile.AddArc(pt.X,pt.Y,26,26,pt.X==0?(pt.Y==0?180:90):(pt.Y==0?270:0),90);
 tile.CloseFigure();
 using(var b=new LinearGradientBrush(new Point(0,0),new Point(64,64),Color.FromArgb(37,52,68),Color.FromArgb(10,16,24)))g.FillPath(b,tile);
 }
 using(var d=new GraphicsPath(FillMode.Alternate)){
 d.AddLine(8,16,19,16); d.AddBezier(19,16,38,16,38,48,19,48); d.AddLine(19,48,8,48); d.CloseFigure();
 d.AddLine(15,23,19,23);d.AddBezier(19,23,28,23,28,41,19,41);d.AddLine(19,41,15,41);d.CloseFigure();
 using(var ink=new SolidBrush(Color.FromArgb(108,232,199)))g.FillPath(ink,d);
 }
 using(var mint=new SolidBrush(Color.FromArgb(108,232,199))){
 g.FillRectangle(mint,36,16,20,7);g.FillRectangle(mint,36,23,7,25);g.FillRectangle(mint,43,29,11,7);
 }
 }
 if(n==64)using(var raw=new BinaryWriter(File.Create(Path.Combine(root,"DF.rgba"))))
 for(int y=0;y<n;y++)for(int x=0;x<n;x++){var c=bmp.GetPixel(x,y);raw.Write(c.R);raw.Write(c.G);raw.Write(c.B);raw.Write(c.A);}
 using(var ms=new MemoryStream()){bmp.Save(ms,ImageFormat.Png);images[i]=ms.ToArray();}
 file.Write((byte)n);file.Write((byte)n);file.Write((ushort)0);file.Write((ushort)1);file.Write((ushort)32);file.Write(images[i].Length);file.Write(offset);offset+=images[i].Length;
 }}
 foreach(var bytes in images)file.Write(bytes);
 }}
}
