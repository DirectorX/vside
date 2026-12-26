# Experimental Dolby Vision FEL input

vside does not bundle a dual-layer source plugin or discover enhancement layers in other outputs. A VapourSynth producer must supply matched original progressive YUV420P10 base (BL) and enhancement (EL) frames.

| Frame | Property | Value |
| --- | --- | --- |
| BL | `_VSIDE_DoviEnhancementVersion` | One integer: `1` for same-grid EL, `2` for half-grid EL. |
| BL | `_VSIDE_DoviEnhancement` | One VapourSynth video frame (the EL). |
| BL | `_Transfer` | One integer, `16` (PQ). |
| Both | `_FieldBased` | One integer, `0` (progressive). |
| Both | `_ChromaLocation` | One integer; values must match. |
| Both | `DolbyVisionRPU` | One complete RPU payload; bytes must match. |
| EL | `_VSIDE_DoviFrameNumber` | One integer, the requested zero-based frame number. |
| EL | `_VSIDE_DoviOutputIndex` | One integer, the selected script output index. |

Version 1 requires identical, even-sized grids. Version 2 requires EL at exactly half BL width and height, BL dimensions divisible by four, and chroma location `0` (left-center) or `2` (top-left). It resamples before inverse quantization and rejects codes exceeding 10 bits. Polynomial luma and polynomial or order-1–3 MMR chroma are supported within the bounded fixed-point contract; MMR requires location `0` or `2` with either version.

## Half-grid filter

Version 2 uses the reference filter from ETSI GS CCM 001 Annex B.3 for both chroma locations. The standard defines a single filter and a single MMR luma alignment, with no variant per chroma location; the RPU does not signal one either. Annex B is informative, so it was checked against a real 3840×2160 P7 FEL sample tagged top-left (37 frames, phase of the cross-spectrum between base and enhancement luma, in enhancement samples):

| | Vertical | Horizontal |
| --- | --- | --- |
| Measured | +0.24 | +0.06 to +0.08 |
| ETSI Annex B | +0.25 | 0 |
| Centered on both axes (FelBaker) | +0.25 | +0.25 |

Known synthetic offsets were recovered within 0.02. Limits: this is one title, and its chroma residual is too small to measure, so the chroma phase for top-left sources rests on the reference filter alone. On five sampled frames, Annex B and a co-sited chroma filter gave different codes for under 1% of chroma samples, by at most 6 enhancement codes.

## Without an enhancement frame

An output that never supplies an enhancement frame is reconstructed from the base layer and its RPU. A frame whose RPU declares a residual that can change pixels is labeled `DV · approximate`; the label appears in the preview badge, the frame properties and report, and the PNG description of snapshots. Frames that need no enhancement data (P5, P8, zero-residual P7 MEL) keep the normal `DV` label, so a stream that mixes MEL and FEL shows each frame's own state. Damaged, conflicting or missing RPU data remains an error.

Turn off **Settings → Preview → Allow approximate picture** to get an error instead. The choice is read when a preview is loaded or refreshed.

## Paired outputs

Keep both transport properties on every frame of a paired output, including MEL frames. Once recognized, pairing is required for that output until reload; raw Diagnostic mode remains available. Frame bindings and RPU equality check declarations, not actual timing or pixel provenance. Producers must align the layers before attaching them.
