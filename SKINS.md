How to write Glassmeter skins
=============================

A skin is a plain text file ending in .ini, in its own folder inside the
skins folder (Documents\Glassmeter\Skins). Every folder that holds .ini files
shows up in the tray menu under Skins. Several .ini files in one folder are
"variants" of one skin: only one of them is loaded at a time.

The format is the same as Rainmeter's, so many simple Rainmeter skins work
with few or no changes. Plugins, Lua scripts and web-reading measures are not
supported.

After editing a skin, right-click it and choose Refresh skin (or Refresh all
skins in the tray menu).


The shape of a skin file
------------------------

    [Rainmeter]          ; or [Skin]: settings for the whole skin
    Update=1000          ; milliseconds between updates

    [Variables]          ; your own values, used as #Name#
    Color=255,255,255

    [MeasureCPU]         ; a measure reads something
    Measure=CPU

    [MeterCPU]           ; a meter draws something
    Meter=String
    MeasureName=MeasureCPU
    Text=CPU %1%
    FontColor=#Color#
    FontSize=12
    X=10
    Y=10

Lines starting with ; are comments. Colours are R,G,B or R,G,B,A (A from 0,
clear, to 255, solid), or hex like FF8800 or FF880080.


Skin settings ([Rainmeter] or [Skin])
-------------------------------------

    Update=1000            how often to update, in milliseconds (0 = never)
    SolidColor=0,0,0,120   background colour
    SolidColor2=...        second colour for a gradient, with GradientAngle=90
    CornerRadius=16        rounded corners (Glassmeter extra)
    BorderColor=255,255,255,40 and BorderWidth=1   a thin edge (extra)
    Blur=1                 frosted glass: your wallpaper, blurred, behind the
                           background colour (extra)
    Shadow=1               a soft shadow (extra)
    SkinWidth=300, SkinHeight=120   fixed size (otherwise it fits the meters)
    LocalFont=#@#Fonts\MyFont.ttf   use a font file that comes with the skin
    LeftMouseUpAction=...  actions for clicks anywhere on the skin
    @Include=#@#Common.inc another file's sections (variables, styles)


Built-in variables
------------------

    #CURRENTPATH#   this skin's folder        #@#  the root folder's @Resources
    #SKINSPATH#     the skins folder          #CURRENTCONFIG#  e.g. Glass\Clock
    #SCREENAREAWIDTH#, #SCREENAREAHEIGHT#, #WORKAREAWIDTH#, #WORKAREAHEIGHT#
    #CRLF#          a line break in text


Measures
--------

    Measure=CPU                 processor use, 0 to 100
    Measure=PhysicalMemory      memory in use, bytes (Total=1 for the total)
    Measure=Memory              committed memory (RAM + page file)
    Measure=SwapMemory          page file in use
    Measure=FreeDiskSpace       free bytes on Drive=C: (Total=1 for the size,
                                InvertMeasure=1 for used space)
    Measure=NetIn / NetOut / NetTotal   bytes per second, all adapters
    Measure=Battery             BatteryInfo=Percent, Plugged, Charging or TimeLeft
    Measure=Time                Format=%H:%M (see the codes below),
                                TimeZone=9 for another zone (hours from UTC)
    Measure=Uptime              Format=%d days %H:%M
    Measure=Calc                Formula=MeasureCPU * 2 (see Formulas)
    Measure=String              String=any text, can use [MeasureName]
    Measure=NowPlaying          PlayerType=Title, Artist, Player, Progress,
                                Position, Duration, State or Cover
                                (anything in Windows' media controls)

Options for every measure: MinValue, MaxValue, InvertMeasure=1,
AverageSize=3 (smooths), UpdateDivider=5 (update every 5th time), Disabled=1,
Substitute="old":"new","":"shown when empty".

Rainmeter's Plugin=PowerPlugin and Plugin=NowPlaying are understood too.

Time codes: %H hour (00-23), %I hour (01-12), %M minute, %S second, %p AM/PM,
%A weekday, %a short weekday, %B month, %b short month, %d day, %m month
number, %Y year, %y two-digit year, %j day of year. Put # after % to drop the
leading zero: %#I, %#d.

Uptime codes: %d days, %H hours (0-23), %h total hours, %M minutes, %S seconds.


Meters
------

Every meter has X, Y, W, H, Hidden=1, SolidColor (a background behind it),
CornerRadius (rounds that background; extra), Padding=l,t,r,b, MeterStyle=
(take options from other sections, separated by |) and mouse actions.

X and Y can be a number, a formula in brackets like (#Width# / 2), and can end
in r (from the previous meter's position) or R (from its far edge):
Y=4R puts a meter 4 pixels below the one before it.

Meter=String
    Text=CPU %1%   (%1 is MeasureName, %2 is MeasureName2, ...; [MeasureCPU]
                    also works anywhere)
    FontFace=Segoe UI, FontSize=10 (points), FontColor, FontWeight=300 or 600,
    StringStyle=Bold, StringAlign=Left/Center/Right with Top/Center/Bottom
    (e.g. CenterCenter), StringCase=Upper/Lower/Proper, StringEffect=Shadow or
    Border with FontEffectColor, ClipString=1 (cut with …) or 2 (wrap) with W,
    Prefix, Postfix.
    Numbers: NumOfDecimals=1, Percentual=1, AutoScale=1 (k, M, G by 1024; 2 by
    1000), Scale=1024.

Meter=Bar
    MeasureName, BarColor, BarOrientation=Horizontal (default Vertical),
    Flip=1, CornerRadius for a pill-shaped bar.

Meter=Line (a graph over time; one point per pixel of W)
    MeasureName, MeasureName2..., LineColor, LineColor2..., LineWidth=1.5,
    AutoScale=1, Fill=1 (shaded area under the line; extra), Flip=1,
    HorizontalLines=1 with HorizontalLinesCount and HorizontalColor.

Meter=Histogram
    Like Line but filled: PrimaryColor (and SecondaryColor with MeasureName2).

Meter=Roundline (rings and dials)
    MeasureName, W, H, LineStart (inner radius), LineLength (outer radius),
    StartAngle and RotationAngle in radians (0 = 3 o'clock, -1.5708 = 12
    o'clock, 6.2832 = all the way round), Solid=1 for a ring, LineColor,
    TrackColor (the ring's empty part; extra), LineCap=Round (extra).
    Without Solid=1 it draws a needle LineWidth wide.

Meter=Image
    ImageName=#@#Images\logo.png (PNG files), W, H, PreserveAspectRatio=1
    (fit) or 2 (fill and crop), ImageAlpha=200, CornerRadius.
    With MeasureName set to a NowPlaying measure with PlayerType=Cover, it
    shows the album art.

Meter=Shape
    Shape=Rectangle x,y,w,h,radius | Fill Color 255,0,0 | StrokeWidth 1 | Stroke Color 0,0,0
    Shape2=Ellipse cx,cy,rx,ry | ...
    Shape3=Line x1,y1,x2,y2 | StrokeWidth 2 | Stroke Color ...
    Shape4=Path MyPath | Fill Color ...   with  MyPath=0,0 | LineTo 10,0 |
           CurveTo x,y,cx,cy | ClosePath 1
    Fill LinearGradient MyGradient   with  MyGradient=90 | 255,0,0 ; 0.0 | 0,0,255 ; 1.0
    Extend MyModifiers   adds modifiers kept in another option.


Formulas
--------

Calc measures and numbers in brackets can use + - * / % ** (power),
comparisons (> < >= <= = !=), && ||, choices (MeasureCPU > 80 ? 1 : 0) and
abs, round(x, decimals), floor, ceil, min, max, clamp(x, low, high), sqrt,
sin, cos, tan, atan, log, ln, exp. Measure names give their current value.


Mouse actions
-------------

On a meter or the whole skin: LeftMouseUpAction, LeftMouseDownAction,
LeftMouseDoubleClickAction, RightMouseUpAction (Ctrl + right-click still opens
the menu), MiddleMouseUpAction, MouseScrollUpAction, MouseScrollDownAction,
MouseOverAction, MouseLeaveAction.

An action is one or more [ ] groups:

    LeftMouseUpAction=["C:\Program Files\App\app.exe"]
    LeftMouseUpAction=[https://www.example.com]
    LeftMouseUpAction=[!CommandMeasure MeasureNP "PlayPause"]
    MouseOverAction=[!SetOption MeterBack SolidColor 255,255,255,40][!Redraw]

Bangs: !Refresh, !RefreshApp, !Unload, !Redraw, !ShowMeter, !HideMeter,
!ToggleMeter, !SetVariable Name Value, !SetOption Section Key Value,
!CommandMeasure Measure "PlayPause|Next|Previous" (music),
!ActivateConfig "Folder\Skin" "File.ini", !DeactivateConfig, !ToggleConfig,
!Move X Y.

Only add actions that open programs you trust: a skin runs what you write.
