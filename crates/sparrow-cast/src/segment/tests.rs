use super::*;
use crate::nal;

const CLIP: &[u8] = include_bytes!("../../tests/fixtures/clip.mpegts");

fn cut(chunks: usize, stream: &[u8]) -> (Vec<Segment>, String) {
    let mut segmenter = Segmenter::new();
    let segments = stream
        .chunks(chunks)
        .flat_map(|chunk| segmenter.push(chunk).unwrap())
        .collect();
    (segments, segmenter.codecs().unwrap().into())
}

/// The start of the first PES packet on `pid`, as a receiver finds it.
fn first_payload(segment: &Segment, pid: u16) -> Vec<u8> {
    let mut payload = Vec::new();
    let packets = segment.data.as_chunks::<TS_PACKET_BYTES>().0;
    for packet in packets {
        if u16::from_be_bytes([packet[1] & 0x1f, packet[2]]) != pid {
            continue;
        }
        let starts = packet[1] & 0x40 != 0;
        assert!(starts || !payload.is_empty(), "it starts in the middle");
        if starts && !payload.is_empty() {
            break;
        }
        let adapted = packet[3] & 0x20 != 0;
        payload.extend_from_slice(
            &packet[if adapted {
                5 + usize::from(packet[4])
            } else {
                4
            }..],
        );
    }
    assert_eq!(payload[..3], [0, 0, 1]);
    payload.split_off(9 + usize::from(payload[8]))
}

#[test]
fn every_segment_starts_with_a_key_frame_and_carries_aac() {
    let (segments, codecs) = cut(1_000, CLIP);
    assert_eq!(codecs, "avc1.64000a,mp4a.40.2");
    assert_eq!(segments.len(), 4);
    for segment in &segments {
        assert!((segment.seconds - 2.).abs() < 0.001, "{}", segment.seconds);
        assert!(!segment.discontinuity);
        assert!(nal::h264_starts_here(&first_payload(segment, 0x100)));
        let audio = first_payload(segment, 0x101);
        // The layer bits tell ADTS from the MP2 that came in.
        assert_eq!((audio[0], audio[1] & 0xf6), (0xff, 0xf0));
    }
}

#[test]
fn a_source_that_starts_over_is_marked() {
    let (segments, _) = cut(4_096, &[CLIP, CLIP].concat());
    let marks: Vec<_> = segments
        .iter()
        .map(|segment| segment.discontinuity)
        .collect();
    // The last second before the jump closes its own segment.
    assert_eq!(
        marks,
        [false, false, false, false, false, true, false, false, false]
    );
}

#[test]
fn a_clock_that_stands_still_ends_the_stream() {
    let mut segmenter = Segmenter::new();
    segmenter.push(CLIP).unwrap();
    // The middle of a picture that never ends.
    let mut packet = [0xff; TS_PACKET_BYTES];
    packet[..4].copy_from_slice(&[0x47, 0x01, 0x00, 0x10]);
    let more = packet.repeat(1_000);
    let ended = (0..MAX_SEGMENT_BYTES / more.len() + 1).find_map(|_| segmenter.push(&more).err());
    assert_eq!(ended, Some(SegmentError::Endless));
}

#[test]
fn a_programme_without_h264_is_refused() {
    let mut assembler = SectionAssembler::default();
    let mut programme = CLIP
        .as_chunks::<TS_PACKET_BYTES>()
        .0
        .iter()
        .find_map(|packet| {
            let header = PacketHeader::parse(packet).unwrap();
            let sections = (header.pid == 0x1000).then(|| assembler.ingest(header, packet))?;
            parse_pmt(sections.unwrap().first()?, 0x1000).ok()
        })
        .unwrap();
    assert!(Streams::new(&programme).is_ok());

    const HEVC: u8 = 0x24;
    programme
        .streams
        .iter_mut()
        .find(|stream| stream.stream_type == H264)
        .unwrap()
        .stream_type = HEVC;
    assert_eq!(
        Streams::new(&programme).err(),
        Some(SegmentError::UnsupportedVideo)
    );
}
