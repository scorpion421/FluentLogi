use super::*;
use crate::nibble::U4;

#[test]
fn parses_cid_info_flags_and_metadata() {
    let mut payload = [0; 16];
    payload[0..=1].copy_from_slice(&0x00c3u16.to_be_bytes());
    payload[2..=3].copy_from_slice(&0x009cu16.to_be_bytes());
    payload[4] = 0b1111_0001;
    payload[5] = 7;
    payload[6] = 2;
    payload[7] = 0b0000_0011;
    payload[8] = 0b0000_1111;

    let info = CidInfo::from_payload(payload);

    assert_eq!(info.cid, ControlId(0x00c3));
    assert_eq!(info.task_id, TaskId(0x009c));
    assert_eq!(info.position, 7);
    assert_eq!(info.group, 2);
    assert_eq!(info.group_mask, GroupMask(0b0000_0011));
    assert!(info.flags.is_mouse());
    assert!(info.flags.contains(CidFlags::REPROGRAMMABLE));
    assert!(info.flags.is_divertable());
    assert!(info.flags.is_persistently_divertable());
    assert!(info.flags.is_virtual_control());
    assert!(info.flags.supports_raw_xy());
    assert!(info.flags.supports_force_raw_xy());
    assert!(info.flags.supports_analytics_key_events());
    assert!(info.flags.supports_raw_wheel());
    assert_eq!(info.flags.raw(), 0x0ff1);
}

#[test]
fn builds_temporary_diversion_payload() {
    let payload = CidReportingChange {
        diverted: Some(true),
        raw_xy: Some(true),
        ..Default::default()
    }
    .to_payload(ControlId(0x00c3));

    assert_eq!(&payload[0..=1], &0x00c3u16.to_be_bytes());
    assert_eq!(payload[2], 0x33);
    assert_eq!(payload[3], 0);
    assert_eq!(payload[4], 0);
    assert_eq!(payload[5], 0);
}

/// `setCidReporting` reads remap `0` as "keep the previously configured remap",
/// so a remap is cleared by remapping the control to itself, never by `None`.
#[test]
fn remap_none_keeps_and_the_own_cid_clears() {
    let cid = ControlId(0x00c3);
    let keep = CidReportingChange::default().to_payload(cid);
    assert_eq!(&keep[3..=4], &[0, 0]);
    let clear = CidReportingChange {
        remap: Some(cid),
        ..Default::default()
    }
    .to_payload(cid);
    assert_eq!(&clear[3..=4], &0x00c3u16.to_be_bytes());
}

#[test]
fn parses_reporting_state() {
    let mut payload = [0; 16];
    payload[0..=1].copy_from_slice(&0x00c3u16.to_be_bytes());
    payload[2] = (1 << 0) | (1 << 2) | (1 << 4) | (1 << 6);
    payload[3..=4].copy_from_slice(&0x00c4u16.to_be_bytes());
    payload[5] = (1 << 0) | (1 << 2);

    let reporting = CidReporting::from_payload(payload);

    assert!(reporting.diverted);
    assert!(reporting.persistently_diverted);
    assert!(reporting.raw_xy);
    assert!(reporting.force_raw_xy);
    assert_eq!(reporting.remap, Some(ControlId(0x00c4)));
    assert!(reporting.analytics_key_events);
    assert!(reporting.raw_wheel);
}

#[test]
fn decodes_events() {
    let mut payload = [0; 16];
    payload[0..=1].copy_from_slice(&0x00c3u16.to_be_bytes());
    payload[2..=3].copy_from_slice(&0x00c4u16.to_be_bytes());
    assert_eq!(
        event::decode_event_payload(0, &payload),
        Some(ReprogControlsEvent::DivertedButtons([
            ControlId(0x00c3),
            ControlId(0x00c4),
            ControlId(0),
            ControlId(0),
        ]))
    );

    let mut payload = [0; 16];
    payload[0..=1].copy_from_slice(&(-5i16).to_be_bytes());
    payload[2..=3].copy_from_slice(&12i16.to_be_bytes());
    assert_eq!(
        event::decode_event_payload(1, &payload),
        Some(ReprogControlsEvent::DivertedRawMouseXy { dx: -5, dy: 12 })
    );

    let mut payload = [0; 16];
    payload[0] = 0b0001_0011;
    payload[1..=2].copy_from_slice(&123i16.to_be_bytes());
    assert_eq!(
        event::decode_event_payload(4, &payload),
        Some(ReprogControlsEvent::DivertedRawWheel {
            resolution: RawWheelResolution::High,
            periods: U4::from_lo(3),
            delta_vertical: 123,
        })
    );
}

/// Another client's `setCidReporting` reaches this channel only as a response
/// that matches none of its requests. The event stream publishes it as a
/// reporting change. This channel's own response is never published, matched
/// or late, and no other unmatched response is either.
#[test]
fn event_stream_publishes_only_another_clients_set_cid_reporting_response() {
    use std::sync::Arc;

    use crate::channel::mock::{MockRawHidChannel, channel_with_reader};
    use crate::feature::{CreatableFeature as _, EmittingFeature as _};
    use crate::protocol::v20::{Message, MessageHeader};

    let header = |function, software| MessageHeader {
        device_index: 2,
        feature_index: 7,
        function_id: U4::from_lo(function),
        software_id: U4::from_lo(software),
    };
    let [cid_hi, cid_lo] = 0x00c3u16.to_be_bytes();
    // `diverted` valid, value 0: hand the control back.
    let mut undivert = [0; 16];
    undivert[..3].copy_from_slice(&[cid_hi, cid_lo, 0b10]);
    let mut divert = undivert;
    divert[2] = 0b11;

    futures::executor::block_on(async {
        let (raw, handle) = MockRawHidChannel::new();
        // The default policy: every request of this channel carries id 1.
        let channel = Arc::new(channel_with_reader(raw).await);
        let feature = ReprogControlsFeature::new(Arc::clone(&channel), 2, 7);
        let events = feature.listen();

        // This channel's own write: the matched echo answers the caller only.
        handle.queue_response(Message::Long(header(3, 1), divert).into());
        let echo = feature
            .set_cid_reporting(
                ControlId(0x00c3),
                CidReportingChange {
                    diverted: Some(true),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(echo.diverted, Some(true));

        // Unmatched, but not another client's change: a late response with
        // this channel's id, another client's read, and a short report that
        // is too short to be the echo.
        handle
            .send_incoming(Message::Long(header(3, 1), undivert).into())
            .await;
        handle
            .send_incoming(Message::Long(header(2, 9), undivert).into())
            .await;
        handle
            .send_incoming(Message::Short(header(3, 9), [cid_hi, cid_lo, 0b10]).into())
            .await;
        // Another client's `setCidReporting` response.
        handle
            .send_incoming(Message::Long(header(3, 9), undivert).into())
            .await;
        // The read thread delivers in order, so this broadcast arrives last.
        handle
            .send_incoming(Message::Long(header(0, 0), [0; 16]).into())
            .await;

        assert_eq!(
            events.recv().await.unwrap(),
            ReprogControlsEvent::ReportingChangedElsewhere(CidReportingChangeEcho {
                cid: ControlId(0x00c3),
                diverted: Some(false),
                persistently_diverted: None,
                force_raw_xy: None,
                raw_xy: None,
                remap: None,
                analytics_key_events: None,
                raw_wheel: None,
            })
        );
        assert_eq!(
            events.recv().await.unwrap(),
            ReprogControlsEvent::DivertedButtons([ControlId(0); 4])
        );
        assert!(events.is_empty());
    });
}

#[test]
fn reprog_controls_v2_and_v3_support_short_and_partial_payloads() {
    use std::sync::Arc;

    use crate::channel::mock::{MockRawHidChannel, channel_with_reader};
    use crate::feature::{CreatableFeature as _, EmittingFeature as _};
    use crate::protocol::v20::{Message, MessageHeader};

    let header = |feature_index, function, software| MessageHeader {
        device_index: 1,
        feature_index,
        function_id: U4::from_lo(function),
        software_id: U4::from_lo(software),
    };

    futures::executor::block_on(async {
        let (raw, handle) = MockRawHidChannel::new();
        let channel = Arc::new(channel_with_reader(raw).await);
        let v2 = ReprogControlsV2Feature::new(Arc::clone(&channel), 1, 4);
        let v3 = ReprogControlsV3Feature::new(Arc::clone(&channel), 1, 5);
        let v2_events = v2.listen();

        handle.queue_response(Message::Short(header(4, 0, 1), [6, 0, 0]).into());
        let Ok(count) = v2.get_count().await else {
            panic!("v2 get_count failed");
        };
        assert_eq!(count, 6);

        // 5-byte v2 getCidInfo payload inside a long report (bytes 5..16 zero).
        let mut v2_info = [0u8; 16];
        v2_info[0..5].copy_from_slice(&[0x00, 0x52, 0x00, 0x38, 0x31]);
        handle.queue_response(Message::Long(header(4, 1, 1), v2_info).into());
        let Ok(info2) = v2.get_cid_info(0).await else {
            panic!("v2 get_cid_info failed");
        };
        assert_eq!(info2.cid, ControlId(0x0052));
        assert_eq!(info2.task_id, TaskId(0x0038));
        assert!(info2.flags.is_mouse());
        assert!(info2.flags.is_divertable());
        assert_eq!(info2.position, 0);

        // Short 3-byte getCidReporting reply on v2.
        handle.queue_response(Message::Short(header(4, 2, 1), [0x00, 0x52, 0x01]).into());
        let Ok(rep2) = v2.get_cid_reporting(ControlId(0x0052)).await else {
            panic!("v2 get_cid_reporting failed");
        };
        assert!(rep2.diverted);
        assert_eq!(rep2.remap, None);

        // Short setCidReporting echo on v2.
        handle.queue_response(Message::Short(header(4, 3, 1), [0x00, 0x52, 0x03]).into());
        let Ok(echo2) = v2
            .set_cid_reporting(
                ControlId(0x0052),
                CidReportingChange {
                    diverted: Some(true),
                    ..Default::default()
                },
            )
            .await
        else {
            panic!("v2 set_cid_reporting failed");
        };
        assert_eq!(echo2.diverted, Some(true));

        // 8-byte v3 getCidInfo payload + remap reporting.
        let mut v3_info = [0u8; 16];
        v3_info[0..8].copy_from_slice(&[0x00, 0x56, 0x00, 0x3e, 0x31, 0x00, 0x01, 0x03]);
        handle.queue_response(Message::Long(header(5, 1, 1), v3_info).into());
        let Ok(info3) = v3.get_cid_info(1).await else {
            panic!("v3 get_cid_info failed");
        };
        assert_eq!(info3.cid, ControlId(0x0056));
        assert_eq!(info3.group, 1);
        assert_eq!(info3.group_mask, GroupMask(0x03));

        let mut v3_echo = [0u8; 16];
        v3_echo[0..5].copy_from_slice(&[0x00, 0x56, 0x03, 0x00, 0x53]);
        handle.queue_response(Message::Long(header(5, 3, 1), v3_echo).into());
        let Ok(echo3) = v3
            .set_cid_reporting(
                ControlId(0x0056),
                CidReportingChange {
                    diverted: Some(true),
                    remap: Some(ControlId(0x0053)),
                    ..Default::default()
                },
            )
            .await
        else {
            panic!("v3 set_cid_reporting failed");
        };
        assert_eq!(echo3.diverted, Some(true));
        assert_eq!(echo3.remap, Some(ControlId(0x0053)));

        // Event emission on v2.
        handle
            .send_incoming(Message::Short(header(4, 0, 0), [0x00, 0x52, 0x00]).into())
            .await;
        let Ok(ev) = v2_events.recv().await else {
            panic!("expected v2 diverted button event");
        };
        assert!(ev.is_pressed(ControlId(0x0052)));
    });
}
