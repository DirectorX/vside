//! Frame inspector: distinguish reported data from how Preview is displaying it.
use super::*;
use crate::video::{
    ColorMetadata, ColorTag, MetadataValue, SampleKind, SignalRange, SourceFamily, Transfer,
};
use gpui_kit::component::{
    accordion::Accordion, clipboard::Clipboard, description_list::DescriptionList,
};

const SECTIONS: [&str; 4] = [
    "Color metadata",
    "HDR metadata",
    "Preview processing",
    "Raw frame properties",
];

fn descriptions() -> DescriptionList {
    DescriptionList::horizontal()
        .small()
        .columns(1)
        .label_width(px(84.))
        .bordered(false)
}

fn transfer(color: &ColorMetadata) -> &'static str {
    match color.transfer_kind() {
        Transfer::Pq => "PQ",
        Transfer::Hlg => "HLG",
        Transfer::Sdr => "SDR",
        Transfer::Linear => "Linear",
        Transfer::Unknown => "Unknown",
    }
}

fn range(value: SignalRange) -> &'static str {
    match value {
        SignalRange::Full => "Full",
        SignalRange::Limited => "Limited",
        SignalRange::Unknown => "Unknown",
        SignalRange::Conflict => "Conflicting tags",
    }
}

fn primaries(code: i64) -> Option<&'static str> {
    match code {
        1 => Some("BT.709"),
        9 => Some("BT.2020"),
        11 => Some("DCI-P3"),
        12 => Some("Display P3"),
        _ => None,
    }
}

fn tag(value: ColorTag, label: impl FnOnce(i64) -> Option<&'static str>) -> String {
    match value {
        ColorTag::Missing => "Not reported".into(),
        ColorTag::Invalid => "Invalid".into(),
        ColorTag::Value(2) => "Unspecified (2)".into(),
        ColorTag::Value(code) => {
            label(code).map_or_else(|| format!("Code {code}"), |name| format!("{name} ({code})"))
        }
    }
}

fn range_code(value: ColorTag) -> String {
    match value {
        ColorTag::Value(code) => code.to_string(),
        other => tag(other, |_| None),
    }
}

fn source_format(frame: &VideoFrame) -> String {
    let source = &frame.source;
    let (w, h) = frame.dimensions();
    if source.sample == SampleKind::Integer {
        let format = match (source.family, source.subsampling) {
            (SourceFamily::Yuv, (0, 0)) => Some("YUV444P"),
            (SourceFamily::Yuv, (1, 0)) => Some("YUV422P"),
            (SourceFamily::Yuv, (1, 1)) => Some("YUV420P"),
            (SourceFamily::Gray, _) => Some("Gray"),
            _ => None,
        };
        if let Some(format) = format {
            return format!("{format}{} · {w} × {h}", source.bits);
        }
    }
    let family = match (source.family, source.subsampling) {
        (SourceFamily::Yuv, (0, 0)) => "YUV 4:4:4",
        (SourceFamily::Yuv, (1, 0)) => "YUV 4:2:2",
        (SourceFamily::Yuv, (1, 1)) => "YUV 4:2:0",
        (SourceFamily::Yuv, _) => "YUV",
        (SourceFamily::Rgb, _) => "RGB",
        (SourceFamily::Gray, _) => "Gray",
    };
    let sample = if source.sample == SampleKind::Float {
        " float"
    } else {
        ""
    };
    format!("{w} × {h} · {family}, {}-bit{sample}", source.bits)
}

fn hdr_metadata(color: &ColorMetadata) -> impl Iterator<Item = (&str, &MetadataValue)> {
    color.ancillary.iter().filter_map(|(key, value)| {
        ColorMetadata::is_hdr_property(key).then_some((key.as_str(), value))
    })
}

fn metadata_value(value: &MetadataValue, limit: usize) -> String {
    fn numbers<T: ToString>(values: &[T], limit: usize) -> String {
        let mut text = values
            .iter()
            .take(limit)
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        if values.len() > limit {
            text.push_str(&format!(" … ({} values)", values.len()));
        }
        if text.is_empty() {
            "Empty".into()
        } else {
            text
        }
    }
    match value {
        MetadataValue::Integers(v) => numbers(v, limit),
        MetadataValue::Floats(v) => numbers(v, limit),
        MetadataValue::Data(v) => format!("{} bytes", v.len()),
        MetadataValue::Unavailable => "Unavailable".into(),
    }
}

fn muted(text: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

impl Preview {
    fn preview_description(&self, frame: &VideoFrame, native_active: bool) -> &'static str {
        if native_active {
            if frame.dovi_reconstructed() {
                "Dolby Vision · native HDR"
            } else {
                match frame.color.transfer_kind() {
                    Transfer::Pq => "PQ · native HDR",
                    Transfer::Hlg => "HLG · native HDR",
                    _ => "Native HDR",
                }
            }
        } else {
            self.presentation.map_or("Not available", |presentation| {
                presentation.badge(&frame.color)
            })
        }
    }

    pub(super) fn frame_properties_panel(
        &self,
        native_active: bool,
        native_notice: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(frame) = self.precision.as_ref() else {
            return muted("No frame has been displayed yet.", cx).into_any_element();
        };
        let color = frame.source_color();
        let primaries_name = match color.primaries {
            ColorTag::Value(code) => {
                primaries(code).map_or_else(|| tag(color.primaries, primaries), str::to_owned)
            }
            _ => tag(color.primaries, primaries),
        };
        let dovi = if frame.dovi_reconstructed() {
            "Reconstructed"
        } else if color.has_dolby_vision_metadata() {
            "Indicators detected · not applied"
        } else {
            "No indicators detected"
        };
        let overview = descriptions()
            .item("Preview", self.preview_description(frame, native_active), 1)
            .item("Source", source_format(frame), 1)
            .item(
                "Signal",
                format!("{} · {}", transfer(color), range(color.range_kind())),
                1,
            )
            .item("Primaries", primaries_name, 1)
            .item("Dolby Vision", dovi, 1);
        let owner = cx.weak_entity();
        let mut details = Accordion::new("frame-property-sections")
            .small()
            .bordered(true)
            .on_toggle_click(move |open, _, cx| {
                _ = owner.update(cx, |this, cx| {
                    this.frame_properties_section = open.first().copied();
                    cx.notify();
                });
            });
        for (index, title) in SECTIONS.iter().enumerate() {
            let open = self.frame_properties_section == Some(index);
            details = details.item(|item| {
                let item = item.title(*title).open(open);
                if !open {
                    return item;
                }
                item.child(match index {
                    0 => self.color_metadata_panel(frame, cx),
                    1 => self.hdr_metadata_panel(color, cx),
                    2 => div()
                        .text_xs()
                        .child(self.processing_report(frame, native_active, native_notice))
                        .into_any_element(),
                    _ => {
                        if self.raw_properties.is_empty() {
                            muted("No raw frame properties reported.", cx).into_any_element()
                        } else {
                            div()
                                .text_xs()
                                .font_family(cx.theme().mono_font_family.clone())
                                .child(self.raw_properties.clone())
                                .into_any_element()
                        }
                    }
                })
            });
        }
        div()
            .id("frame-properties")
            .test_support()
            .flex()
            .flex_col()
            .gap_3()
            .child(overview)
            .child(details)
            .into_any_element()
    }

    fn color_metadata_panel(&self, frame: &VideoFrame, cx: &App) -> AnyElement {
        let color = frame.source_color();
        let reported = descriptions()
            .item(
                "Transfer",
                tag(color.transfer, |_| {
                    (color.transfer_kind() != Transfer::Unknown).then(|| transfer(color))
                }),
                1,
            )
            .item("Primaries", tag(color.primaries, primaries), 1)
            .item(
                "Matrix",
                tag(color.matrix, |code| match code {
                    0 => Some("RGB"),
                    1 => Some("BT.709"),
                    9 => Some("BT.2020 NCL"),
                    10 => Some("BT.2020 CL"),
                    _ => None,
                }),
                1,
            )
            .item("Range", range(color.range_kind()), 1)
            .item("_Range", range_code(color.range), 1)
            .item("_ColorRange", range_code(color.legacy_range), 1);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(muted("Reported by the source frame", cx))
            .child(reported)
            .child(muted("Preview interpretation", cx))
            .child(
                descriptions()
                    .item("Transfer", transfer(&frame.color), 1)
                    .item("Range", range(frame.color.range_kind()), 1),
            )
            .when(frame.color.matrix_assumed_709, |view| {
                view.child(muted(
                    "Missing matrix interpreted as BT.709 for diagnostic conversion.",
                    cx,
                ))
            })
            .when(frame.color.range_defaulted, |view| {
                view.child(muted("Source did not report a range.", cx))
            })
            .when(!color.has_dolby_vision_metadata(), |view| {
                view.child(muted(
                    "Missing or stripped metadata does not rule out Dolby Vision.",
                    cx,
                ))
            })
            .into_any_element()
    }

    fn hdr_metadata_panel(&self, color: &ColorMetadata, cx: &App) -> AnyElement {
        let mut values = hdr_metadata(color).peekable();
        if values.peek().is_none() {
            return muted("No HDR mastering or light-level properties reported.", cx)
                .into_any_element();
        }
        // Long VapourSynth keys don't fit alongside values at inspector width.
        let list = values.fold(
            DescriptionList::vertical().small().columns(1),
            |list, (key, value)| list.item(key.to_owned(), metadata_value(value, 8), 1),
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(muted("Values as reported by the source", cx))
            .child(list)
            .when(color.ancillary_truncated, |body| {
                body.child(muted("Some metadata could not be retained.", cx))
            })
            .into_any_element()
    }

    fn processing_report(
        &self,
        frame: &VideoFrame,
        native_active: bool,
        native_notice: &str,
    ) -> String {
        let presentation = if native_active {
            native_notice.to_owned()
        } else {
            let description = self
                .presentation
                .map_or_else(String::new, |p| p.describe(&frame.color));
            format!("{description}\n{native_notice}")
        };
        format!("{presentation}\n\n{}", frame.describe())
    }

    pub(super) fn copy_frame_report(&self, cx: &Context<Self>) -> Clipboard {
        let owner = cx.weak_entity();
        Clipboard::new("copy-frame-report")
            .small()
            .tooltip("Copy frame report")
            .accessibility_label("Copy frame report")
            .value_fn(move |window, cx| {
                let Some(view) = owner.upgrade() else {
                    return SharedString::default();
                };
                let this = view.read(cx);
                let Some(frame) = this.precision.as_ref() else {
                    return SharedString::default();
                };
                let native_active = this.native.active();
                let notice = this.native.notice(window);
                let mut report = format!(
                    "{}\n{}\n\n{}",
                    this.preview_description(frame, native_active),
                    source_format(frame),
                    this.processing_report(frame, native_active, &notice)
                );
                let mut hdr = hdr_metadata(frame.source_color()).peekable();
                if hdr.peek().is_some() {
                    use std::fmt::Write as _;
                    report.push_str("\n\nHDR metadata\n");
                    for (name, value) in hdr {
                        _ = writeln!(report, "{name}: {}", metadata_value(value, usize::MAX));
                    }
                }
                if !this.raw_properties.is_empty() {
                    report.push_str("\n\nRaw frame properties\n");
                    report.push_str(&this.raw_properties);
                }
                report.into()
            })
    }
}
