//! Explicit producer contract. Never infer EL from another output or media path.
use super::*;
use crate::video::{OriginalCodes, SourceFormat};

pub(super) const FRAME: &str = "_VSIDE_DoviEnhancement";
const VERSION: &str = "_VSIDE_DoviEnhancementVersion";
const NUMBER: &str = "_VSIDE_DoviFrameNumber";
const OUTPUT: &str = "_VSIDE_DoviOutputIndex";
#[cfg(test)]
mod tests;

pub(super) fn declared(frame: &Frame<'_>) -> bool {
    frame
        .props()
        .keys()
        .any(|key| key == FRAME || key == VERSION)
}

pub(super) fn capture(
    original: &Frame<'_>,
    width: u32,
    height: u32,
    source: &SourceFormat,
    location: u8,
    output: i32,
    number: usize,
) -> Result<Option<Arc<OriginalCodes>>> {
    let props = original.props();
    if !props.keys().any(|key| key == FRAME) {
        ensure!(
            !props.keys().any(|key| key == VERSION),
            "Enhancement version declared without an enhancement frame"
        );
        return Ok(None);
    }
    ensure!(
        props.value_count(VERSION).ok() == Some(1),
        "Exactly one enhancement producer contract version required"
    );
    let half_grid = match props.get_int(VERSION).ok() {
        Some(1) => false,
        Some(2) => true,
        _ => bail!("Unsupported or missing enhancement producer contract version"),
    };
    ensure!(
        props.value_count(FRAME).ok() == Some(1),
        "Exactly one enhancement video frame required"
    );
    OriginalCodes::check_paired_size(width, height, source)?;
    ensure!(
        props.value_count("_FieldBased").ok() == Some(1)
            && props.value_count("_ChromaLocation").ok() == Some(1),
        "Paired base requires scalar progressive/chroma declarations"
    );
    let frame = props
        .get_video_frame(FRAME)
        .context("Enhancement property must be a video frame")?;
    let extra = frame.props();
    ensure!(
        !extra.keys().any(|key| key == FRAME || key == VERSION),
        "Nested enhancement frame property is unsupported"
    );
    ensure!(
        extra.value_count(NUMBER).ok() == Some(1) && extra.value_count(OUTPUT).ok() == Some(1),
        "Enhancement requires one explicit frame-number/output binding"
    );
    ensure!(
        extra.get_int(NUMBER).ok() == Some(number.try_into()?)
            && extra.get_int(OUTPUT).ok() == Some(i64::from(output)),
        "Enhancement frame-number/output binding mismatch"
    );
    let extra_width = u32::try_from(frame.width(0))?;
    let extra_height = u32::try_from(frame.height(0))?;
    OriginalCodes::check_enhancement_grid(
        (width, height),
        (extra_width, extra_height),
        location,
        half_grid,
    )?;
    ensure!(
        color::source_format(&frame)? == *source,
        "Enhancement format must match original YUV420P10"
    );
    ensure!(
        extra.value_count("_FieldBased").ok() == Some(1)
            && extra.get_int("_FieldBased").ok() == Some(0),
        "Enhancement requires progressive _FieldBased=0"
    );
    ensure!(
        extra.value_count("_ChromaLocation").ok() == Some(1)
            && extra.get_int("_ChromaLocation").ok() == Some(i64::from(location)),
        "Enhancement chroma phase mismatch"
    );
    let metadata = color::metadata(&frame);
    ensure!(
        metadata.range_kind() != SignalRange::Conflict,
        "Conflicting enhancement range declarations"
    );
    ensure!(
        !metadata.ancillary_truncated,
        "Enhancement metadata capture limit reached"
    );
    let mut planes = std::array::from_fn(|_| Vec::new());
    for (p, plane) in planes.iter_mut().enumerate() {
        let count = frame
            .width(p)
            .checked_mul(frame.height(p))
            .context("Enhancement plane dimensions overflow")?;
        plane
            .try_reserve_exact(count)
            .context("Allocating original enhancement codes")?;
        for y in 0..frame.height(p) {
            plane.extend_from_slice(frame.plane_row::<u16>(p, y));
        }
    }
    Ok(Some(Arc::new(OriginalCodes::new(
        extra_width,
        extra_height,
        planes,
        source.clone(),
        metadata,
        location,
        (output, number),
    )?)))
}
