# Linux preview: assessment and improvement plan

## What differs from macOS

- macOS presents linear Display P3 through Metal/Core Animation EDR. Linux native HDR uses wgpu/Vulkan to encode BT.2100 PQ into a Wayland subsurface. If that path is unavailable or disabled, the preview instead renders an 8-bit dithered sRGB image with CPU tone mapping. Linux native HDR is opt-in per preview: enable **Native HDR** in **Display**. An HDR-enabled desktop does not tell us which path vside took.
- Linux renders against a 203-nit reference and uses the Wayland preferred HDR target peak. It uses a nominal 1,000 nits when feedback is missing, but stays SDR if the compositor reports no usable headroom. Neither the app's peak budget nor the desktop's reported peak is a panel measurement. Reconstructed Dolby Vision uses generic mapping, not Dolby display management or metadata passthrough, on both platforms.
- Native HDR playback normally skips rebuilding the CPU SDR raster once the native surface is active. It still fetches and converts frames through VapourSynth, reconstructs supported DV on the CPU, uploads about 95 MiB of packed RGB32F per UHD frame, and renders the PQ canvas. Vulkan FIFO acquisition and presentation run on the UI thread. The SDR fallback instead uses the CPU color renderer, whose explicit SIMD path is currently AArch64-only. These are candidates, not measured playback bottlenecks.

## Baseline on the reported Linux setup

Bazzite/KDE Plasma 6.8.3 (Wayland), 3840×2160 at 60 Hz and 170% scale, HDR enabled. The host uses Mesa 26.3.1; the Void container uses Mesa 26.2.7. The host reported 400-nit SDR brightness, 90% SDR gamut widening, and a 1,800-nit peak override. Record these settings for reproduction; they are not recommendations or calibration results.

| Void release test (RX 9070 XT / RADV) | Result |
| --- | --- |
| Offscreen PQ reference comparison | Pass; maximum difference of one 10-bit PQ code value on tested fixtures |
| Wayland PQ/DV smoke | Pass; `Rgb10a2Unorm` / FIFO, 1,800-nit Wayland target, PQ and reconstructed DV frames submitted |
| UHD upload + HDR conversion | 8.51–12.83 ms p50 / 8.87–19.35 ms p95 across runs |
| UHD PQ canvas render | 0.21–5.30 ms p50 / 0.27–8.27 ms p95 across runs |

Native PQ is available on this stack when explicitly requested; this does not establish which path was active during the reported color problem. The offscreen result points away from a large PQ shader error on the tested inputs, not away from compositor, source metadata or mapping issues. Upload plus conversion is the dominant **measured GPU-path stage** and sometimes exceeds a 60 fps frame interval at p95. These are desktop wall-clock runs, not controlled GPU timestamp measurements; repeat under a stable load before using them to assess optimization gains. End-to-end decode, reconstruction, presentation stalls and cadence remain unmeasured.

## First improvements

- Linux Vulkan now keeps one size-matched RGB32F storage buffer per HDR renderer rather than recreating it for each frame. Writes and conversion submissions are ordered on the same queue. No sample format or color math changed; output textures remain independent. The offscreen reference test submits distinct frames back-to-back (including a size change) before reading any result.
- In six interleaved Void release runs on the RX 9070 XT, steady-state UHD upload plus conversion went from **9.58–9.65 ms p50 / 9.64–10.07 ms p95** to **5.27–6.03 ms p50 / 5.34–6.39 ms p95**. This is roughly a 37–45% median reduction for that stage, not end-to-end playback. First-frame allocation is outside the measured samples. The renderer retains one source buffer (about 95 MiB at UHD) while alive.
- Native-to-SDR recovery now renders on the background executor instead of blocking the UI thread. The previous raster stays available until recovery finishes, and results for superseded frames or modes are discarded. This addresses a recovery stall, not steady-state SDR throughput.

## Windowed 4K playback measurements

Five seconds per case in the Void release build (VapourSynth R66, KDE Wayland/RADV), with Catch Up on. The input was a synthetic YUV420P10 script alternating two flat frames, with generated profile 8.1 RPU for the DV case. This exercises VapourSynth, the preview, and the real Wayland window, but not a media decoder or real-world content. Delivery counts accepted SDR frames or submitted HDR frames, not compositor scanout.

| Source | Delivery rate | Request to delivery p50 / p95 | Largest measured CPU stage (p50) |
| --- | ---: | ---: | --- |
| SDR 24 fps | 9.0 fps | 109.9 / 121.8 ms | SDR rendering, 62.2 ms |
| PQ 24 fps | 20.7 fps | 47.4 / 57.2 ms | RGB packing, 23.7 ms |
| PQ 60 fps | 20.1 fps | 49.1 / 57.4 ms | RGB packing, 24.1 ms |
| DV 24 fps | 8.5 fps | 118.7 / 121.6 ms | DV reconstruction, 101.3 ms |

Vulkan acquire and present each stayed below 0.25 ms at p95 across these HDR runs. Prioritize CPU work on this setup: prototype reducing the planar-to-packed RGB copy for PQ, profile the reconstruction kernels for DV, and evaluate the x86 SDR renderer separately. Repeat with a representative media script before generalizing the results. Do the paused HDR-vs-SDR reference comparison before changing color policy.

## PQ → SDR follow-up

The native HDR path was reported smooth, but PQ → SDR still ran poorly. A separate Void release benchmark timed only 4K PQ/BT.2020 → sRGB raster rendering, without VapourSynth, RGB packing or presentation. Skipping gamut compression for in-gamut pixels brought the median across three interleaved runs from **65–66 to 57 ms** for a neutral ramp and **63–64 to 59–60 ms** for mixed colors. Saturated patches stayed at about **63–64 ms**. The optimization preserves the existing shoulder, gamut compression for out-of-gamut colors and dithering. The retained regression checks neutral and saturated ramps against the scalar reference to within one 8-bit code value.

A Linux x86-64 AVX2 row kernel now handles PQ → SDR where supported, with scalar fallback on older CPUs and for short row tails. In three same-binary, interleaved release runs, median 4K PQ → SDR conversion was **11.6–13.7 ms** across the neutral, mixed and saturated patterns, vs **47.3–59.4 ms** with the scalar path forced (about 4× faster). The existing reference checks cover both target gamuts and odd-width rows. Native HDR and non-PQ paths do not use this kernel. The one-off benchmark and scalar override were removed.

Even with faster tone mapping, this benchmark excludes RGB conversion/packing and presentation. Recheck actual fallback playback to see how much these remaining stages limit it.

An AVX2 planar-to-packed RGB prototype was not kept: in four interleaved 4K release runs, a fresh packed buffer took **19.7–19.9 ms** median with the existing scalar loop and **18.8–19.1 ms** with AVX2. The subsequent `VideoFrame` construction and non-finite scan took **4.6 ms** either way. A roughly 1 ms gain did not justify adding unsafe architecture-specific code. The prototype and temporary benchmark were removed. For a larger improvement, investigate eliminating the intermediate packed copy (for example, retaining owned planes through native upload) before revisiting SIMD for this stage. Any such change must preserve full float precision, source identity and non-finite handling.

## Dolby Vision reconstruction follow-up

Most reconstruction time went to the analytic PQ curve. A 24 KiB piecewise table now estimates it, and a pixel keeps the estimate only when the table's error bound cannot change any rounded f32 channel; about 1% of benchmark pixels fall back to the analytic curve. The bound is checked by dense sampling with a fourfold margin, not proven. Polynomial-only mappings also use exact per-frame reshape tables. MMR channels still evaluate the reshape per pixel (improved later, see below).

Median 4K 4:2:0 reconstruction with four workers, on a synthetic gradient with noise. This excludes VapourSynth, packing and presentation:

| Mapping | macOS before | macOS after | Linux VM before | Linux VM after |
| --- | ---: | ---: | ---: | ---: |
| P5 | 292 ms | 74 ms | 316 ms | 129 ms |
| P8.1 polynomial | 296 ms | 74 ms | 315 ms | 129 ms |
| P8.1 with order-3 MMR chroma | 300 ms | 155 ms | 349 ms | 217 ms |

Every output pixel matched the analytic result bit for bit in all three cases on both systems. The Linux figures come from an 8-core aarch64 Debian VM and three interleaved same-binary runs, built without LTO because the release profile ran out of memory there; do not compare them directly with macOS or the shipped build. The flat frames in the windowed measurements above favored the old PQ cache, so their DV figure understates the old cost of real content. Windowed DV playback has not been remeasured, and 4K reconstruction alone still exceeds the 41.7 ms frame interval at 24 fps. The temporary benchmark was removed.

Writing out the 3×3 matrix product instead of using iterators then took the same non-LTO VM build from **130–131 to 78 ms** for P5 and P8.1 polynomial, and from **219 to 190 ms** for MMR (medians of three interleaved runs, still bit-exact). The macOS release build, which uses fat LTO, did not change. Fat LTO already removes that overhead, so this step only helps builds without it.

The full app could not be linked with fat LTO in the VM or in an 8 GB container, so the release-profile Linux figures come from a crate containing only the `video` module, built with the same profile and run in the same VM (medians of three interleaved runs, all bit-exact). On macOS the same crate reproduced the full app's reconstruction times within a few percent.

| Mapping | Linux VM before | PQ and reshape tables | Plus matrix product |
| --- | ---: | ---: | ---: |
| P5 | 266 ms | 77 ms | 76 ms |
| P8.1 polynomial | 262 ms | 76 ms | 76 ms |
| P8.1 with order-3 MMR chroma | 275 ms | 158 ms | 160 ms |

The shared CPU worker cap is now the number of cores the OS reports instead of four, and workers take 16-row tiles instead of 64-row ones. FEL composition keeps its own cap of four. Median 4K reconstruction from the `video`-only release crate on a 10-core M1 Max, idle and with six busy threads competing:

| Mapping | Idle, 4 workers | Idle, 10 workers | Loaded, 4 workers | Loaded, 10 workers |
| --- | ---: | ---: | ---: | ---: |
| P5 | 66 ms | 37 ms | 91 ms | 59 ms |
| P8.1 with order-3 MMR chroma | 127 ms | 71 ms | 157 ms | 103 ms |

Both cases used 16-row tiles; their effect was not isolated. Other work was running on the Mac, so treat small differences as noise. A runtime tuner that compared neighboring worker counts on live frames was tried and removed: in most runs it was no faster than using every core, and noise could settle it on too few. UI responsiveness and real playback with every core in use still need checking.

MMR frames now look up polynomial channels individually, share the MMR powers between both chroma channels, and convert coefficients once per frame. Every step keeps the reference evaluation order, and all benchmark pixels stayed bit-exact. With every core in use, 4K order-3 MMR reconstruction went from **74 to 53 ms** on the M1 Max and from **81 to 57 ms** on the noisier VM (median of four and fastest of four interleaved runs, respectively). Polynomial mappings did not change measurably, at about 36 ms and 40 ms. Files that need MMR therefore still miss the 41.7 ms interval at 24 fps, before counting frame fetch and presentation.

A headless release-profile run over real media on the M1 Max timed the stages around reconstruction. Frame fetch took about 0.3–0.9 ms (median) for the 1080p60 DV samples and 2–2.5 ms for a 4K HDR10 remux, so requesting the next frame early did not raise throughput and was not added. For the 4K remux, RGB conversion took about 20 ms and SDR rendering 17–20 ms. The Mac was heavily loaded by other work during these runs, so they show which stages matter, not achievable frame rates.

Single-threaded checks added about 8 ms to each 4K DV frame. The 10-bit input check now vectorizes (**4.1 to 0.5 ms**), and DV frames skip a finite-value scan (**4.3 ms**) that reconstruction already guarantees. Other frames keep that scan, now **2.1 ms**. These are isolated timings; the end-to-end gain was not measured.

## Native HDR brightness on the LG test display

With KDE SDR brightness set to 150 nits and the manual peak override cleared, Wayland reported a 150-nit reference white and an 800-nit target. The LG advertised PQ but did not advertise a peak in EDID; 800 nits is not a panel measurement. A protocol trace confirmed Mesa tagged vside’s child surface with BT.2020 primaries and PQ transfer. Both desktop captures of the affected frame were 8-bit sRGB, so their difference cannot establish a PQ rendering error. The HDR badge now reports both compositor values. With KDE overridden to 300 nits, mpv's native PQ presentation still appeared brighter in a matched screenshot. Its Wayland image description carried a 300-nit mastering peak and light-level metadata that vside lacked. vside now signals its rendered peak via `VK_EXT_hdr_metadata` on supported drivers. A Wayland protocol trace verified the initial 300-nit description and a staged change to 600 nits. The transform itself is unchanged. A later full-window comparison isolated the residual darkening to the client frame: its black shadows blended over the PQ child through the transparent parent. With compositor-drawn decorations, two full-preview gray patches matched mpv exactly (163 and 197 in the desktop capture, previously 109 and 132). Lamp and shadow samples in the original test shot also matched within two 8-bit capture codes. The video remains below the UI so popups keep their normal stacking. Compositors that decline server decorations use SDR until the toolkit can omit its interior shadow for these windows.

## macOS / Linux color parity

Metal and Vulkan apply the same transfer curves, Display P3 matrix, luminance shoulder, and gamut compression to the prepared float HDR texture. Linux now reads back that texture in the GPU regression using the same tolerance as the Metal check, then independently verifies the final BT.2020 PQ codes. Wayland uses the reported peak directly instead of rounding down to the macOS EDR step size. These checks do not equate a Core Animation EDR surface with a Wayland PQ surface or verify either physical panel.

PQ → SDR uses the same 203-nit reference and shoulder on both platforms; it does not run through Metal or WGSL. A neutral 10-bit PQ ramp matches within one 8-bit code value for the macOS Display P3 and Linux sRGB output targets. Their gamuts differ intentionally: the current Linux UI surface is sRGB, and feeding it raw Display P3 values would produce incorrect colors. A wider SDR gamut requires explicit support through the window backend, not just changing the CPU matrix.

For the real test shot (frame 22148), the same BestSource/VapourSynth RGB was rendered through both SDR targets and the 8-bit results converted back to a common XYZ space. Mean relative luminance (SDR white = 1) was **0.010490 in both**, with a mean absolute per-pixel difference of **0.000108**. The lamp and shadow samples also agreed. That tests the app’s SDR rendering, not the units’ physical SDR white, contrast, profile or compositor behavior. The temporary real-media comparison was removed.

## Reproduce and isolate

Use the release profile; `scripts/void-cargo` defaults to a debug build when called with no arguments and keeps container artifacts under `target/void/`. The container uses its own Vulkan userspace, even though it connects to the host compositor and GPU. Collect results separately for the Void run and the shipped AppImage; don't infer one from the other.

```sh
./scripts/void-cargo run --release --locked
./scripts/void-cargo test --release --locked gpu_pq_output_matches_reference -- --ignored --nocapture
./scripts/void-cargo test --release --locked presents_pq_and_dolby_vision_on_a_wayland_subsurface -- --ignored --nocapture
./scripts/void-cargo test --release --locked benchmark_4k_hdr_gpu -- --ignored --nocapture
```

The offscreen test checks PQ code values, not compositor output. The smoke test opens a real window and exercises swapchain submission; it doesn't verify physical scanout or panel color. The GPU benchmark is serialized and excludes source decode, DV reconstruction, and swapchain/compositor timing.

1. Reproduce with SDR Rec.709 bars, a tagged PQ gray ramp and BT.2020 patches, HLG, and supported DV with known original planes/RPU. Capture source properties, the tooltip on the preview's color status badge (active PQ or exact SDR fallback reason), adapter/driver and surface format, peak budget, desktop SDR white/gamut settings, output scale and refresh. Compare paused frames first, then playback. For HDR sources on Wayland, record both native HDR and forced SDR on the same clip. Keep X11 as an SDR fallback check, not an HDR test.
2. Compare the same frame on the same panel with a trusted color-managed player. Normalize reference white, target luminance and tone-mapping intent first. On KDE, run a controlled check with SDR gamut widening off for the fallback comparison; don't change desktop defaults or add a compensating app transform based on a single display. Use snapshots/offscreen measurements to isolate app-generated pixels from compositor and panel behavior. A snapshot is not scanout.
3. Establish a 1080p/2160p timeline for SDR, PQ and DV. Measure p50/p95 for VapourSynth fetch/resize, DV reconstruction, SDR conversion, upload/GPU preparation, and UI acquire/submit/present. Also measure cadence over a stable run at known source and display rates: requested frames, accepted/submitted frames, and late or skipped frames. Where possible, use compositor presentation feedback to distinguish a submission from a displayed frame. Report 24 fps (41.7 ms frame interval) and 60 fps (16.7 ms) separately. GPU submit timings alone aren't GPU completion timings.

## Implementation order

1. **Make fallback and device selection diagnosable.** Report the negotiated format, present mode and Vulkan adapter in the preview's color status tooltip and the smoke test. If negotiation fails, compare the advertised format/color-space pairs on the actual adapter. Verify multi-GPU selection and host/container/AppImage parity before changing adapter policy.
2. **Fix the color stage that fails the comparison.** If offscreen output differs from the reference, fix the pixel pipeline and add regression patches. If only onscreen output differs, verify the child's Wayland image description, the compositor's preferred target luminance, SDR white/gamut settings, and behavior when moving across outputs. Keep strict SDR fallback instead of sending PQ to an untagged surface. Don't tune HDR against an SDR fallback or change the shared macOS transform to correct a Linux presentation issue.
3. **Optimize the measured bottleneck.** If upload dominates, prototype bounded buffer/texture reuse or a smaller input representation, checking precision against the existing pixel tests. If acquire/present stalls the UI, investigate nonblocking acquisition or presentation scheduling without dropping the last valid frame. If CPU work dominates, profile VapourSynth and DV reconstruction separately from SDR rendering; test x86 SIMD if the scalar SDR path is the bottleneck. Keep backpressure bounded and check seek, pause, resize and HDR-to-SDR recovery.
4. **Validate before widening support.** Start with the reported KDE/RADV stack, then check a second compositor/driver and SDR-only and mixed-output configurations. Track code-value parity, fallback behavior, and playback cadence alongside memory and UI responsiveness. Revisit automatic HDR only once live output detection and mixed-output fallback are reliable. Keep macOS behavior unchanged unless a shared regression is demonstrated.
