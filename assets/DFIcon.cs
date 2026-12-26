using System;
using System.IO;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
public static class DFIcon {
 public static void Generate(string root) {
 Write(root,false); Write(root,true);
 }
 static void Write(string root,bool cli){
 int[] sizes = {16,20,24,32,40,48,64,128,256};
 using(var file = new BinaryWriter(File.Create(Path.Combine(root,cli?"DF-cli.ico":"DF.ico")))){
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
 using(var mint=new SolidBrush(cli?Color.FromArgb(174,174,174):Color.FromArgb(108,232,199))){
 if(n<=24){
 g.ResetTransform();g.SmoothingMode=SmoothingMode.None;g.PixelOffsetMode=PixelOffsetMode.None;
 int w=n/8, top=n/4, x=n/8, end=n-top, stroke=cli?w-1:w;
 int right=n/2-1;
 g.FillRectangle(mint,x,top,stroke,end-top);
 g.FillRectangle(mint,x,top,right-x-1,stroke);
 g.FillRectangle(mint,x,end-stroke,right-x-1,stroke);
 g.FillRectangle(mint,right-stroke,top+1,stroke,end-top-2);
 if(stroke==1){g.FillRectangle(mint,right-2,top+1,1,1);g.FillRectangle(mint,right-2,end-2,1,1);}
 int fx=n/2+1;
 g.FillRectangle(mint,fx,top,stroke,end-top);
 g.FillRectangle(mint,fx,top,n-x-fx,stroke);
 g.FillRectangle(mint,fx,n/2-1,n-x-fx-1,stroke);
 }else if(cli){
 using(var pen=new Pen(mint.Color,4)){
 g.DrawLine(pen,10,16,10,48);
 g.DrawLine(pen,10,18,19,18);g.DrawBezier(pen,19,18,35,18,35,46,19,46);g.DrawLine(pen,19,46,10,46);
 g.DrawLine(pen,39,16,39,48);g.DrawLine(pen,39,18,56,18);g.DrawLine(pen,39,32,53,32);
 }
 }else{
 using(var d=new GraphicsPath(FillMode.Alternate)){
 d.AddLine(8,16,19,16); d.AddBezier(19,16,38,16,38,48,19,48); d.AddLine(19,48,8,48); d.CloseFigure();
 d.AddLine(15,23,19,23);d.AddBezier(19,23,28,23,28,41,19,41);d.AddLine(19,41,15,41);d.CloseFigure();
 g.FillPath(mint,d);
 }
 g.FillRectangle(mint,36,16,20,7);g.FillRectangle(mint,36,23,7,25);g.FillRectangle(mint,43,29,11,7);
 }
 }
 }
 if(!cli && n==64)using(var raw=new BinaryWriter(File.Create(Path.Combine(root,"DF.rgba"))))
 for(int y=0;y<n;y++)for(int x=0;x<n;x++){var c=bmp.GetPixel(x,y);raw.Write(c.R);raw.Write(c.G);raw.Write(c.B);raw.Write(c.A);}
 using(var ms=new MemoryStream()){bmp.Save(ms,ImageFormat.Png);images[i]=ms.ToArray();}
 file.Write((byte)n);file.Write((byte)n);file.Write((ushort)0);file.Write((ushort)1);file.Write((ushort)32);file.Write(images[i].Length);file.Write(offset);offset+=images[i].Length;
 }}
 foreach(var bytes in images)file.Write(bytes);
 }}
}
