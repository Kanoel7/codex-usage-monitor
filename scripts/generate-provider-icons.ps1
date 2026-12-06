# Rebuild the embedded provider marks from the attributed SVG sources.
#
# Each mark is rendered by WPF directly at every pixel size the widget can
# draw (12-40 px covers 100%-250% DPI), so drawing never resamples a bitmap.
# Resampling a 64 px bitmap down to 16 px with DrawIconEx dropped thin strokes
# and clipped the edge rays of the Claude mark.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationCore, WindowsBase
$IconDirectory = Join-Path $PSScriptRoot '..\src\icons\providers'
$SizedDirectory = Join-Path $IconDirectory 'sized'
New-Item -ItemType Directory -Force -Path $SizedDirectory | Out-Null

function Save-Mark($Geometry, $Brush, [int]$Size, [string]$Path, [double]$Embolden = 0) {
    # Fit the path's real bounds (not the 24 px viewBox) into the canvas with a
    # small inset, so antialiased edges stay inside the bitmap.
    $Bounds = $Geometry.Bounds
    $Inset = [Math]::Max(0.5, $Size / 32.0)
    $Scale = ($Size - 2 * $Inset) / [Math]::Max($Bounds.Width, $Bounds.Height)
    $OffsetX = ($Size - $Bounds.Width * $Scale) / 2 - $Bounds.X * $Scale
    $OffsetY = ($Size - $Bounds.Height * $Scale) / 2 - $Bounds.Y * $Scale
    $Transform = [Windows.Media.TransformGroup]::new()
    $Transform.Children.Add([Windows.Media.ScaleTransform]::new($Scale, $Scale))
    $Transform.Children.Add([Windows.Media.TranslateTransform]::new($OffsetX, $OffsetY))
    $Placed = $Geometry.Clone()
    $Placed.Transform = $Transform

    $Visual = [Windows.Media.DrawingVisual]::new()
    [Windows.Media.RenderOptions]::SetEdgeMode($Visual, [Windows.Media.EdgeMode]::Unspecified)
    $Context = $Visual.RenderOpen()
    # Thin line art (the OpenAI knot) loses contrast at 14-16 px; a fine
    # outline in the fill color keeps its strokes as bright as the bars.
    $Pen = $null
    if ($Embolden -gt 0) { $Pen = [Windows.Media.Pen]::new($Brush, $Embolden * [Math]::Min(1.0, 24.0 / $Size)) }
    $Context.DrawGeometry($Brush, $Pen, $Placed)
    $Context.Close()
    $Bitmap = [Windows.Media.Imaging.RenderTargetBitmap]::new($Size, $Size, 96, 96, [Windows.Media.PixelFormats]::Pbgra32)
    $Bitmap.Render($Visual)
    $Encoder = [Windows.Media.Imaging.PngBitmapEncoder]::new()
    $Encoder.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($Bitmap))
    $Stream = [IO.File]::Create($Path)
    try { $Encoder.Save($Stream) } finally { $Stream.Dispose() }
}

# Marks use the same color as the provider's bars and percentages: one set
# for dark taskbars and one for light taskbars (see window.rs and codex_color).
$Providers = @(
    @{Name='claude'; Svg='claude'; Dark='#F09A7A'; Light='#A94F32'; Legacy='#D97757'; Embolden=0},
    @{Name='openai'; Svg='openai'; Dark='#7AB5F0'; Light='#326EA9'; Legacy='#5E9FDB'; Embolden=0.2},
    @{Name='antigravity'; Svg='antigravity'; Dark='#7AF0B5'; Light='#2A8F5E'; Legacy='#52C78B'; Embolden=0}
)
$Converter = [Windows.Media.BrushConverter]::new()
foreach ($Provider in $Providers) {
    [xml]$Svg = Get-Content -Raw -LiteralPath (Join-Path $IconDirectory ($Provider.Svg + '.svg'))
    $Geometry = [Windows.Media.Geometry]::Parse($Svg.svg.path.d)
    Save-Mark $Geometry $Converter.ConvertFromString($Provider.Legacy) 64 (Join-Path $IconDirectory ($Provider.Name + '.png'))
    foreach ($Theme in 'dark', 'light') {
        $Brush = $Converter.ConvertFromString($Provider[$Theme.Substring(0,1).ToUpper() + $Theme.Substring(1)])
        foreach ($Size in 12..40) {
            Save-Mark $Geometry $Brush $Size (Join-Path $SizedDirectory ('{0}-{1}-{2}.png' -f $Provider.Name, $Theme, $Size)) $Provider.Embolden
        }
    }
}
