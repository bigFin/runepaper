# Rendering experiments

These are independent of extracting PaperToy Desktop. None predetermines
a renderer backend, a package manifest, or a WebView. Keep visual quality,
performance, and host compatibility separate in the evidence.

## Retained-mesh Pipes

Prototype a self-contained offline WebGL 2 page outside RunePaper.
Compare against current GLSL on the same GPU at the same actual render
resolution, frame rate, and comparable quality. Freeze a grown scene and
check camera and resize changes against a clean redraw of the same scene.
Verify paused and idle behavior as well as active rendering.

Test the same bundle in two desktop hosts separately. Opening in both
does not establish pause, context recovery, or Linux wallpaper support.
If WebGL wins and a backend choice is needed, add a native retained-mesh
control before attributing any gain to WebGL. The test is about retained
geometry first, not about choosing a browser runtime.

## Gemmarium: live scaling and baked playback

**Measured:** in a private offscreen RTX 3090 test at 1920×1080 output,
75% internal resolution reduced median GPU render time from 3.22 to
1.89 ms with some loss of fine detail. At 50%, it took 1.04 ms, with more
visible softening. A simple temporal blend improved frozen frames but
left trails in motion. These results do not establish compositor pacing,
power, or performance on other hardware.

**Proposed next comparison:** privately bake a short, silent 4K/30 loop
over the intended photo, keeping the photo sharp and the desktop chrome
live. Compare it with the live shader on the same machine. Check the seam,
fine detail, hardware decode, and measured GPU use or power. Use a cleared
backdrop for any public artifact.

An alpha video is a separate path for changing the background underneath
the animation. Test transparency and actual decode in the target player
before claiming it is cheaper. A pre-rendered loop cannot react to current
audio; a cheap live effect over video is a separate
[audio capability](audio-controls.md), not proof of live shader motion.

**First bake result:** an offscreen 2880×1620/30 Gemmarium eco bake
preserved RGB contribution and coverage in an exact master. The effect
can contribute light even at zero coverage. Treating its VP9 alpha bake
as ordinary straight-alpha video dimmed that glow. A simple blend pass
that adds the decoded contribution to the background attenuated by
coverage matched the reference much more closely over black, white, and
the intended photo. The opaque 4K derivative is the baseline, not a
requirement to bake the shader again whenever the photo changes.

The Radeon 780M decoded both streams of the actual VP9 alpha sample
with GStreamer VA-API, but the headless chain emitted 29 of 30 frames
and did not establish zero-copy playback. A synthetic clip also lost
its final frame with the software alpha decoder. Test the full loop
boundary and buffer handoff before choosing this chain. No desktop
presentation or power savings have been verified.

**Single-stream control:** packing color and a half-resolution coverage
map into one 3600×1620 H.264 stream let the Radeon 780M host hardware-decode all 30 frames
into VA surfaces. For the photo composite, the decoded result differed
from the exact reference by 0.64 out of 255 on average and by 10 or less
for 99% of channel samples. That does not clear the worst edge errors.
The tested GStreamer path failed to deliver DMA-BUF frames, so the
remaining comparison is the cost and fidelity of the actual playback
blend, not just whether the decoder accepts the file.

**Loop timing:** the one-second capture jumped at the seam. Gemmarium
eco at its defaults has a natural shader-time period of `10π` seconds.
Sampling `10π * n / 942` for `n = 0…941` gives a 31.4-second loop at
30 fps with a negligible speed adjustment. Sparse GPU samples at the
wrap were as close as ordinary neighbors near that point. The full packed
bake encoded all 942 frames in 27 seconds on the RTX 3090 host; the Radeon 780M host decoded all 942
into VA-API surfaces. The encoded wrap exceeded the trial's relative
chroma-change threshold, though the absolute mean change was under half
an 8-bit code value per chroma plane. Check the seam in actual playback.
This timing does not apply to other shaders or audio-driven time.

**First compositor proof:** a disposable player on the RTX 3090 host decoded the
packed clip in software, then unfolded the matte and blended on the
GPU. The same frames matched CPU reference pixels over two backgrounds
in a private Wayland session, including captures from the compositor.
Playback crossed the loop boundary in order; an intentional
double-alpha error failed the pixel check. The Radeon 780M host then passed the same
private Wayland proof with Radeon 780M hardware decode, a download to
system memory and an upload for the GPU blend. One full cycle and three
repeat frames arrived in order; both backgrounds matched the reference,
and interrupt cleanup passed. This is not zero-copy, physical-display
presentation, or evidence that the seam looks invisible.

Before choosing the playback path, compare static, live, opaque and
packed playback on the Radeon 780M host with the same physical output and desktop scene.
Judge the seam and edge quality, and count the cost of the download and
upload in the power result. The GPU driver's power reading and
whole-system power answer different questions; battery charge flow on
AC is not whole-system draw.

**Radeon 780M power screen:** three interleaved 12-second runs per arm used a
private 4K Wayland output at 30 fps with the ordinary desktop left running.
Median AMD driver readings were 15.70 W static, 21.58 W live, 22.19 W
opaque baked, and 20.12 W packed baked. Packed dropped GPU busy from
35% to 11%, but used about 42% of one CPU core for the player and
decoder. Its paired power advantage over live ranged from 0.02 to
1.49 W while static varied by nearly 5 W between runs. Both video arms
downloaded and re-uploaded decoded frames. This does not justify a
battery-saving claim or rule out a better opaque or packed path. Keep
static as the low-cost control, and test fewer copies before repeating
the power comparison. The physical-display seam remains untested.

**Direct decoder-to-renderer follow-up:** the Radeon 780M host's installed mpv could
import the same H.264 atlas from VA-API into OpenGL via DMA-BUF. A small
mpv shader unfolded the coverage, preserved the glow, and matched
reference probes within 3/255 over two backgrounds in private 4K Wayland
captures. This bypasses the decoder-to-CPU round trip; it is not
compositor scanout or a guarantee of no other copies.
The same player ran two complete 31.4-second cycles and exited normally
with no reported drops. This verifies loop playback, not an invisible
seam on a physical screen. The player log showed 50 ms from end of video
to playback restart on that wrap. In a separate four-cycle test using a
short remux of the same bake, that interval was 66–67 ms on all three
wraps, also with no reported drops. This is player timing, not the
duration of a visible hold. If the wrap looks like a pause on the Radeon 780M host, test
a continuous stream containing the same repeated frames to separate seek
latency from changes in the encoded frames before rebaking.

Three interleaved runs at 4K/30 measured 14.24 W static, 29.20 W live,
20.11 W with mpv's VA-API copy path, and 17.64 W with direct import
(median AMD driver readings). Direct import was lower than live in
all three repeats by 3.50–13.05 W and used about 4% of one CPU core
versus 16% for the matched copy mode. The live baseline varied, the
counter is not whole-device power, and the desktop was left running.
This is enough to prefer direct import for an opt-in baked experiment,
not enough to enable an automatic battery policy. Treat an unavailable
or lost direct path as a capability change; don't promise a saving if
the player falls back to copies. Keep static available and verify the
intended wallpaper slot, physical seam, and repeatable device power
before shipping automatic switches.

**Actual photo check:** the same packed file and direct hardware path
composited over the original conifer photo in the Radeon 780M host's private 4K Wayland
session. All 1,620 sampled pixels matched the independent reference
within four 8-bit RGB code values, with median error zero. The checks
rejected a flipped or stretched photo. The photo and all captures
stayed on the Radeon 780M host. The fixture is a temporary preview, not a change to the
wallpaper or proof of physical presentation.

**Encoding bake-off:** keep the verified H.264 atlas as the control.
The Radeon 780M host's private Wayland player also accepted synthetic 3600×1620/30
HEVC Main, HEVC Main 10, and AV1 Main through direct VA-API/EGL import.
That clears a capability check, not a codec decision. Compare the actual
Gemmarium encodes from the same uncompressed input and evaluate color
and coverage after unpacking over dark and light backgrounds. Compare
size and encode cost at similar visual fidelity, then verify direct
playback of the winning candidate. Do not infer power from file size.

The one-second bake-off favored **H.264 CRF17** as the first alternative
to CRF15. It used 24.8% less space, kept coverage error at p99 12/255,
and raised dark and light composite p99 errors by one code value. It did
add larger outliers on some edges, so CRF15 stays the reference. HEVC
CRF18 saved only another 4% versus CRF17 and took nearly twice the CPU
encode time in this sample. AV1 CRF20 was smaller but had more severe
dark edge errors. Part of the edge error already exists in the reduced
coverage map before compression; don't attribute all of it to the codec.
The actual short CRF15, CRF17, HEVC and AV1 clips all opened with direct
VA-API/EGL and the unpack shader in the Radeon 780M host's private session. A fresh
31.4-second bake with the same renderer and time schedule was 63.6 MB
at CRF17 versus 84.5 MB at CRF15 (24.7% smaller). All 942 frames decoded
with correct timestamps; the Radeon 780M host's direct VA-API/EGL player ran two cycles,
with no reported drops and a normal exit. At the CRF17 wrap, mean
chroma change was 29% above nearby frame changes versus about 23% for
CRF15, though the absolute mean change was similar and under half a code
value in each chroma plane for both. Keep CRF15 as the default and CRF17
as a compact candidate until a visual comparison. No power or physical
presentation was measured for these alternative encodes.

## Follow-up: baked loops and an optional hybrid mode

**Idea, not a migration requirement.** For non-reactive content, keep the
live shader and its baked loop as two variants of the same Library item.
Bake explicitly, preferably on AC power. Record the shader and asset
versions, output size, frame rate, and compositing settings alongside the
loop. If those inputs change, keep the last playable loop and mark it
outdated rather than silently baking again. Match the loop's playback
position to the live animation when the engine can do so; test the seam
and the handoff before promising they are seamless.

Try three user-selectable policies first: **Live**, **Baked**, and
**Automatic**. One automatic option would use a baked loop or a cheaper
render preset while idle on battery, then return to live on activity if
the user has opted in. Also let someone choose **always use the lower-cost
variant on battery**. Use actual idle and power-source signals, not
guesses about monitor power. Avoid rapid switching, and don't start the
other engine unless the switch can recover cleanly from failure.

Quiet and explicit Pause or Stop win over automation. A configured
screensaver remains a separate idle action; do not race it for the display.
Never start audio capture implicitly because the user became active.
Before adopting this mode, measure whether the bake and switches save
energy in normal use and test missing video, unsupported decode, and
unplug or activity during a switch. No switch should replace the user's
confirmed wallpaper settings or change the locker.

## Local shader interchange

Test one licensed local Shadertoy-style example that uses a texture, a
same-frame dependency, and initialized previous-frame history. Verify the
pass order, bindings, initialization, and output without network access.
Lively's online Shadertoy embed is not evidence of offline import. Choose an
interchange format only after this test.
