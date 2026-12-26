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

Version 1 requires identical, even-sized grids. Version 2 requires EL at exactly half BL width and height, BL dimensions divisible by four, and left-center chroma location `0`. It resamples before inverse quantization and rejects codes exceeding 10 bits. Polynomial luma and polynomial or order-1–3 MMR chroma are supported within the bounded fixed-point contract; MMR requires location `0` with either version. Native top-left half-grid filtering is unverified and rejected.

## Without an enhancement frame

An output that never supplies an enhancement frame is reconstructed from the base layer and its RPU. A frame whose RPU declares a residual that can change pixels is labeled `DV · approximate`; the label appears in the preview badge, the frame properties and report, and the PNG description of snapshots. Frames that need no enhancement data (P5, P8, zero-residual P7 MEL) keep the normal `DV` label, so a stream that mixes MEL and FEL shows each frame's own state. Damaged, conflicting or missing RPU data remains an error.

Turn off **Settings → Preview → Allow approximate picture** to get an error instead. The choice is read when a preview is loaded or refreshed.

## Paired outputs

Keep both transport properties on every frame of a paired output, including MEL frames. Once recognized, pairing is required for that output until reload; raw Diagnostic mode remains available. Frame bindings and RPU equality check declarations, not actual timing or pixel provenance. Producers must align the layers before attaching them.
