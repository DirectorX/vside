//! Optional compositor feedback. This does not set the surface's PQ encoding.
use super::WaylandEvents;
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::color_management::v1::client::{
    wp_color_management_surface_feedback_v1 as feedback, wp_color_manager_v1 as manager,
    wp_image_description_info_v1 as info, wp_image_description_v1 as description,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct OutputLuminance {
    pub peak: u32,
    pub reference_white: u32,
}

impl OutputLuminance {
    pub(in super::super) fn has_hdr_headroom(self) -> bool {
        self.peak >= 204 && self.peak > self.reference_white
    }
}

#[derive(Default)]
pub(super) struct Luminance {
    generation: u64,
    output: Option<OutputLuminance>,
    pending: Option<description::WpImageDescriptionV1>,
    target: Option<u32>,
    reference: Option<u32>,
}

impl Luminance {
    pub(super) fn output(&self) -> Option<OutputLuminance> {
        self.output
    }

    pub(super) fn request(
        &mut self,
        feedback: &feedback::WpColorManagementSurfaceFeedbackV1,
        qh: &QueueHandle<WaylandEvents>,
    ) {
        if let Some(old) = self.pending.take() {
            old.destroy();
        }
        self.generation = self.generation.wrapping_add(1);
        self.target = None;
        self.reference = None;
        self.pending = Some(feedback.get_preferred(qh, self.generation));
    }

    pub(super) fn close(&mut self) {
        if let Some(description) = self.pending.take() {
            description.destroy();
        }
    }
}

impl Dispatch<manager::WpColorManagerV1, ()> for WaylandEvents {
    fn event(
        _: &mut Self,
        _: &manager::WpColorManagerV1,
        _: manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<feedback::WpColorManagementSurfaceFeedbackV1, ()> for WaylandEvents {
    fn event(
        state: &mut Self,
        object: &feedback::WpColorManagementSurfaceFeedbackV1,
        event: feedback::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if matches!(
            event,
            feedback::Event::PreferredChanged { .. } | feedback::Event::PreferredChanged2 { .. }
        ) {
            state.luminance.request(object, qh);
        }
    }
}

impl Dispatch<description::WpImageDescriptionV1, u64> for WaylandEvents {
    fn event(
        state: &mut Self,
        object: &description::WpImageDescriptionV1,
        event: description::Event,
        generation: &u64,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let data = &mut state.luminance;
        if *generation != data.generation {
            return;
        }
        match event {
            description::Event::Ready { .. } | description::Event::Ready2 { .. } => {
                object.get_information(qh, *generation);
                data.close();
            }
            description::Event::Failed { .. } => {
                data.close();
                data.output = None;
            }
            _ => {}
        }
    }
}

impl Dispatch<info::WpImageDescriptionInfoV1, u64> for WaylandEvents {
    fn event(
        state: &mut Self,
        _: &info::WpImageDescriptionInfoV1,
        event: info::Event,
        generation: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let data = &mut state.luminance;
        if *generation != data.generation {
            return;
        }
        match event {
            info::Event::TargetLuminance { max_lum, .. } => data.target = Some(max_lum),
            info::Event::Luminances { reference_lum, .. } => data.reference = Some(reference_lum),
            info::Event::Done => data.output = reported_output(data.target, data.reference),
            _ => {}
        }
    }
}

// Encoding max_lum can be 10,000 for PQ regardless of the panel. Only use the
// preferred target volume, not the encoding range or MaxCLL metadata.
fn reported_output(target: Option<u32>, reference: Option<u32>) -> Option<OutputLuminance> {
    let (peak, reference_white) = (target?, reference?);
    // Equal peak and white are valid feedback, not missing data. They mean
    // there is no room for HDR highlights (e.g. KDE with an SDR ICC in HDR).
    ((1..=10_000).contains(&peak) && (1..=10_000).contains(&reference_white)).then_some(
        OutputLuminance {
            peak,
            reference_white,
        },
    )
}

#[test]
fn compositor_target_and_reference_white_are_reported_together() {
    assert_eq!(
        reported_output(Some(800), Some(150)),
        Some(OutputLuminance {
            peak: 800,
            reference_white: 150
        })
    );
    assert!(
        reported_output(Some(800), Some(150))
            .unwrap()
            .has_hdr_headroom()
    );
    for (peak, white) in [(200, 200), (203, 203), (800, 800), (250, 300)] {
        let output = reported_output(Some(peak), Some(white)).unwrap();
        assert_eq!((output.peak, output.reference_white), (peak, white));
        assert!(!output.has_hdr_headroom());
    }
    for (peak, white) in [
        (Some(600), None),
        (None, Some(203)),
        (Some(10_001), Some(203)),
    ] {
        assert_eq!(reported_output(peak, white), None);
    }
}
