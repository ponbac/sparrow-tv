//! Reads just enough of H.264 to cut a stream into segments.

/// Iterates over the NAL units of an Annex B byte stream, without start codes.
pub(crate) fn units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut next = start_code(data, 0);
    std::iter::from_fn(move || {
        let start = next? + 3;
        next = start_code(data, start);
        let mut unit = &data[start..next.unwrap_or(data.len())];
        // A four-byte start code and stuffing both leave zeros behind.
        while let [rest @ .., 0] = unit {
            unit = rest;
        }
        Some(unit)
    })
    .filter(|unit| !unit.is_empty())
}

fn start_code(data: &[u8], from: usize) -> Option<usize> {
    let mut at = from;
    while at + 3 <= data.len() {
        match data[at + 2] {
            0 => at += 1,
            1 if data[at] == 0 && data[at + 1] == 0 => return Some(at),
            _ => at += 3,
        }
    }
    None
}

/// Whether a decoder can start at this H.264 picture.
///
/// Broadcasts often send recovery points or plain intra pictures and never an
/// IDR picture, so waiting for one would never produce a second segment.
pub(crate) fn h264_starts_here(data: &[u8]) -> bool {
    let mut parameters = false;
    for unit in units(data) {
        match unit[0] & 0x1f {
            5 => return true,
            6 if has_recovery_point(&unit[1..]) => return true,
            7 => parameters = true,
            1 => return parameters && is_intra_slice(&unit[1..]),
            _ => {}
        }
    }
    false
}

fn has_recovery_point(mut messages: &[u8]) -> bool {
    // Two bytes or fewer hold only the end marker.
    while messages.len() > 2 {
        let Some(kind) = sei_number(&mut messages) else {
            return false;
        };
        if kind == 6 {
            return true;
        }
        let rest = sei_number(&mut messages).and_then(|size| messages.get(size..));
        let Some(rest) = rest else {
            return false;
        };
        messages = rest;
    }
    false
}

fn sei_number(messages: &mut &[u8]) -> Option<usize> {
    let mut total = 0;
    loop {
        let (&byte, rest) = messages.split_first()?;
        *messages = rest;
        total += usize::from(byte);
        if byte != 0xff {
            return Some(total);
        }
    }
}

fn is_intra_slice(slice: &[u8]) -> bool {
    let mut bits = Bits::new(slice);
    let (Some(_first_block), Some(kind)) = (bits.golomb(), bits.golomb()) else {
        return false;
    };
    kind % 5 == 2
}

pub(crate) struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    pub(crate) fn take(&mut self, count: usize) -> Option<u32> {
        let mut value = 0;
        for _ in 0..count {
            let byte = *self.data.get(self.at / 8)?;
            value = value << 1 | u32::from(byte >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        Some(value)
    }

    /// An unsigned Exp-Golomb number.
    pub(crate) fn golomb(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.take(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1_u32 << zeros) - 1 + self.take(zeros)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_split_on_both_start_codes_and_drop_stuffing() {
        let data = [0, 0, 0, 1, 9, 16, 0, 0, 1, 0x65, 1, 2, 0, 0, 0, 0, 1, 7];
        let units: Vec<_> = units(&data).collect();
        assert_eq!(units, [&[9, 16][..], &[0x65, 1, 2], &[7]]);
    }

    #[test]
    fn h264_can_start_without_an_idr_picture() {
        let sps = [0, 0, 1, 0x67, 1];
        // First block 0, slice type 7: an intra slice.
        let intra = [0, 0, 1, 0x41, 0b1000_1000];
        // First block 0, slice type 5: a predicted slice.
        let predicted = [0, 0, 1, 0x41, 0b1001_1000];
        let recovery = [0, 0, 1, 0x06, 1, 2, 0xff, 0xff, 6, 1, 0x80, 0x80];
        let timing = [0, 0, 1, 0x06, 1, 2, 0xff, 0xff, 0x80];

        assert!(h264_starts_here(&[0, 0, 1, 0x65, 1]));
        assert!(h264_starts_here(&[&sps[..], &intra].concat()));
        assert!(h264_starts_here(&[&recovery[..], &predicted].concat()));
        assert!(!h264_starts_here(&intra));
        assert!(!h264_starts_here(&[&sps[..], &predicted].concat()));
        assert!(!h264_starts_here(&[&timing[..], &predicted].concat()));
    }
}
