//! Observable screen-edge flash cell and geometry resolver for Flow handoffs.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use openlogi_hook::DisplayBounds;
use openlogi_ipc::{
    FlowEdgeFlash, FlowEdgeFlashObservation, FlowEdgeSide, OBSERVE_HOLD, Observed,
};
use tokio::sync::watch;

use crate::flow::edge::{DisplayRect, EdgeSide, ExposedEdges};

/// Display lifetime of a single [`FlowEdgeFlash`] highlight before the agent
/// resets the observed state back to `None`.
pub const FLOW_EDGE_FLASH_DURATION: Duration = Duration::from_millis(450);

/// Revision-stamped cell backing [`openlogi_ipc::Agent::observe_flow_edge_flash`].
#[derive(Clone)]
pub struct FlowEdgeFlashCell {
    published: watch::Sender<Observed<FlowEdgeFlashObservation>>,
    sequence: Arc<AtomicU64>,
}

impl Default for FlowEdgeFlashCell {
    fn default() -> Self {
        let (published, _) = watch::channel(Observed::new(
            1,
            FlowEdgeFlashObservation { flash: None },
        ));
        Self {
            published,
            sequence: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl FlowEdgeFlashCell {
    /// Publish a new [`FlowEdgeFlash`], assigning the next monotonic `sequence`
    /// and scheduling automatic dismissal after [`FLOW_EDGE_FLASH_DURATION`].
    pub fn emit(&self, mut flash: FlowEdgeFlash) {
        let seq = self.sequence.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        flash.sequence = seq;
        let mut emitted_revision = 0;
        self.published.send_modify(|obs| {
            obs.revision = obs.revision.wrapping_add(1).max(1);
            obs.value = FlowEdgeFlashObservation {
                flash: Some(flash),
            };
            emitted_revision = obs.revision;
        });
        let published = self.published.clone();
        tokio::spawn(async move {
            tokio::time::sleep(FLOW_EDGE_FLASH_DURATION).await;
            published.send_if_modified(|obs| {
                if obs.revision != emitted_revision || obs.value.flash.is_none() {
                    return false;
                }
                obs.revision = obs.revision.wrapping_add(1).max(1);
                obs.value.flash = None;
                true
            });
        });
    }

    /// Long-poll for the next revision differing from `last_revision`.
    pub async fn observe(
        &self,
        last_revision: Option<u64>,
    ) -> Observed<FlowEdgeFlashObservation> {
        let Some(seen) = last_revision else {
            return self.published.borrow().clone();
        };
        let mut rx = self.published.subscribe();
        let changed = rx.wait_for(|obs| obs.revision != seen);
        match tokio::time::timeout(OBSERVE_HOLD, changed).await {
            Ok(Ok(obs)) => obs.clone(),
            Ok(Err(_)) | Err(_) => self.published.borrow().clone(),
        }
    }
}

const fn ipc_edge_side(side: EdgeSide) -> FlowEdgeSide {
    match side {
        EdgeSide::Left => FlowEdgeSide::Left,
        EdgeSide::Right => FlowEdgeSide::Right,
        EdgeSide::Top => FlowEdgeSide::Top,
        EdgeSide::Bottom => FlowEdgeSide::Bottom,
    }
}

/// Resolve an outgoing or incoming Flow edge crossing `(side, t)` against
/// `displays` into a monitor-scoped [`FlowEdgeFlash`] (`sequence` starts at `0`
/// and is stamped by [`FlowEdgeFlashCell::emit`]).
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "desktop display coordinates and positive dimensions fit within 32-bit pixel bounds"
)]
pub(crate) fn resolve_flow_edge_flash(
    displays: &[DisplayBounds],
    side: EdgeSide,
    t: f64,
) -> Option<FlowEdgeFlash> {
    let rects: Vec<DisplayRect> = displays
        .iter()
        .filter_map(|d| DisplayRect::new(d.x, d.y, d.width, d.height))
        .collect();
    if rects.is_empty() {
        return None;
    }
    let edges = ExposedEdges::from_displays(&rects);
    let segments: Vec<_> = edges.for_side(side).copied().collect();
    let clamped_t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let total: f64 = segments.iter().map(|s| s.end() - s.start()).sum();
    if total <= 0.0 {
        let first = rects[0];
        let mx = first.x().round() as i32;
        let my = first.y().round() as i32;
        let mw = first.width().round().max(1.0) as u32;
        let mh = first.height().round().max(1.0) as u32;
        let span = match side {
            EdgeSide::Left | EdgeSide::Right => mh.cast_signed(),
            EdgeSide::Top | EdgeSide::Bottom => mw.cast_signed(),
        };
        return Some(FlowEdgeFlash {
            side: ipc_edge_side(side),
            monitor_x: mx,
            monitor_y: my,
            monitor_width: mw,
            monitor_height: mh,
            segment_start_px: 0,
            segment_end_px: span,
            sequence: 0,
        });
    }

    let mut remaining = clamped_t * total;
    let mut chosen = *segments.last()?;
    for seg in &segments {
        let len = seg.end() - seg.start();
        if remaining <= len {
            chosen = *seg;
            break;
        }
        remaining -= len;
    }
    let mid = f64::midpoint(chosen.start(), chosen.end());
    let monitor = rects
        .iter()
        .copied()
        .find(|r| match side {
            EdgeSide::Left => {
                (r.x() - chosen.coordinate()).abs() <= 1.0
                    && mid >= r.y()
                    && mid <= r.y() + r.height()
            }
            EdgeSide::Right => {
                ((r.x() + r.width()) - chosen.coordinate()).abs() <= 1.0
                    && mid >= r.y()
                    && mid <= r.y() + r.height()
            }
            EdgeSide::Top => {
                (r.y() - chosen.coordinate()).abs() <= 1.0
                    && mid >= r.x()
                    && mid <= r.x() + r.width()
            }
            EdgeSide::Bottom => {
                ((r.y() + r.height()) - chosen.coordinate()).abs() <= 1.0
                    && mid >= r.x()
                    && mid <= r.x() + r.width()
            }
        })
        .unwrap_or(rects[0]);

    let mx = monitor.x().round() as i32;
    let my = monitor.y().round() as i32;
    let mw = monitor.width().round().max(1.0) as u32;
    let mh = monitor.height().round().max(1.0) as u32;
    let (origin_along, max_along) = match side {
        EdgeSide::Left | EdgeSide::Right => (monitor.y(), mh.cast_signed()),
        EdgeSide::Top | EdgeSide::Bottom => (monitor.x(), mw.cast_signed()),
    };
    let start_px = ((chosen.start() - origin_along).round() as i32).clamp(0, max_along);
    let end_px = ((chosen.end() - origin_along).round() as i32).clamp(start_px, max_along);
    Some(FlowEdgeFlash {
        side: ipc_edge_side(side),
        monitor_x: mx,
        monitor_y: my,
        monitor_width: mw,
        monitor_height: mh,
        segment_start_px: start_px,
        segment_end_px: end_px.max(start_px.saturating_add(1)).min(max_along),
        sequence: 0,
    })
}

#[cfg(test)]
mod tests {
    use openlogi_hook::DisplayBounds;
    use openlogi_ipc::FlowEdgeSide;

    use super::{FLOW_EDGE_FLASH_DURATION, FlowEdgeFlashCell, resolve_flow_edge_flash};
    use crate::flow::edge::EdgeSide;

    #[tokio::test(start_paused = true)]
    async fn cell_increments_sequence_and_revision_then_auto_clears() {
        let cell = FlowEdgeFlashCell::default();
        let initial = cell.observe(None).await;
        assert_eq!(initial.revision, 1);
        assert!(initial.value.flash.is_none());

        let displays = [DisplayBounds {
            x: 0.0,
            y: 0.0,
            width: 2560.0,
            height: 1440.0,
        }];
        let flash = resolve_flow_edge_flash(&displays, EdgeSide::Right, 0.5).expect("resolved");
        assert_eq!(flash.side, FlowEdgeSide::Right);
        assert_eq!(
            (flash.monitor_width, flash.monitor_height, flash.segment_start_px, flash.segment_end_px),
            (2560, 1440, 0, 1440)
        );

        cell.emit(flash);
        let live = cell.observe(Some(initial.revision)).await;
        assert_eq!(live.revision, 2);
        assert_eq!(live.value.flash.expect("live flash").sequence, 1);

        tokio::task::yield_now().await;
        tokio::time::advance(FLOW_EDGE_FLASH_DURATION).await;
        let cleared = cell.observe(Some(live.revision)).await;
        assert_eq!(cleared.revision, 3);
        assert!(cleared.value.flash.is_none());
    }
}
