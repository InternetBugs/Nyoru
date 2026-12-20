$ErrorActionPreference='Stop'
Add-Type -AssemblyName PresentationCore
[xml]$svg=Get-Content -LiteralPath 'icons/nyoru.svg' -Raw
$sizes=16,20,24,32,40,48,64,96,128,256
$target=[IO.MemoryStream]::new()
$writer=[IO.BinaryWriter]::new($target)
$writer.Write([UInt16]0)
$writer.Write([UInt16]1)
$writer.Write([UInt16]$sizes.Length)
$offset=6+16*$sizes.Length
foreach ($size in $sizes) {
  $image=[Windows.Media.DrawingVisual]::new()
  $ctx=$image.RenderOpen()
  $ctx.PushTransform([Windows.Media.ScaleTransform]::new($size/256,$size/256))
  foreach ($path in $svg.svg.path) {
    $brush=[Windows.Media.BrushConverter]::new().ConvertFromString($path.fill)
    $ctx.DrawGeometry($brush, $null, [Windows.Media.Geometry]::Parse($path.d))
  }
  $ctx.Pop()
  $ctx.Close()
  $bmp=[Windows.Media.Imaging.RenderTargetBitmap]::new($size,$size,96,96,[Windows.Media.PixelFormats]::Pbgra32)
  $bmp.Render($image)
  $encoder=[Windows.Media.Imaging.PngBitmapEncoder]::new()
  $encoder.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($bmp))
  $stream=[IO.MemoryStream]::new()
  $encoder.Save($stream)
  $writer.Write([byte]($size%256))
  $writer.Write([byte]($size%256))
  $writer.Write([UInt16]0)
  $writer.Write([UInt16]1)
  $writer.Write([UInt16]32)
  $writer.Write([UInt32]$stream.Length)
  $writer.Write([UInt32]$offset)
  $entry=$target.Position
  $target.Position=$offset
  $writer.Write($stream.ToArray())
  $offset=$target.Position
  $target.Position=$entry
  if ($size -eq 256) { [IO.File]::WriteAllBytes((Join-Path $PWD 'target/icon-preview.png'),$stream.ToArray()) }
}
[IO.File]::WriteAllBytes((Join-Path $PWD 'icons/nyoru.ico'),$target.ToArray())
