//! What a screen says about itself, for desktops that do not pass it on.

/// Whether the screen on this connector takes HDR10: the PQ curve and BT.2020 colours.
pub(super) fn takes_hdr(connector: &str) -> bool {
    let Ok(outputs) = std::fs::read_dir("/sys/class/drm") else { return false };
    outputs.flatten().any(|output| {
        let name = output.file_name();
        // `card1-HDMI-A-1`
        let is_it = name.to_str().and_then(|name| name.split_once('-')).is_some_and(|(_, name)| name == connector);
        is_it && std::fs::read(output.path().join("edid")).is_ok_and(|edid| describes_hdr(&edid))
    })
}

fn describes_hdr(edid: &[u8]) -> bool {
    let (mut pq, mut bt2020) = (false, false);
    // The first block has nothing on this. CTA-861 extensions do.
    for block in edid.as_chunks::<128>().0.iter().skip(1).filter(|block| block[0] == 0x02) {
        let end = usize::from(block[2]).min(127);
        let mut at = 4;
        while at < end {
            let (tag, length) = (block[at] >> 5, usize::from(block[at] & 0x1f));
            let data = &block[(at + 1).min(127)..(at + 1 + length).min(127)];
            if tag == 7 {
                match data {
                    [5, colors, ..] => bt2020 |= colors & 0b1110_0000 != 0,
                    [6, curves, ..] => pq |= curves & 0b100 != 0,
                    _ => {}
                }
            }
            at += 1 + length;
        }
    }
    pq && bt2020
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edid(blocks: &[&[u8]]) -> Vec<u8> {
        let mut edid = vec![0; 256];
        edid[128] = 0x02;
        let mut at = 132;
        for block in blocks {
            edid[at] = 7 << 5 | block.len() as u8;
            edid[at + 1..at + 1 + block.len()].copy_from_slice(block);
            at += 1 + block.len();
        }
        edid[130] = (at - 128) as u8;
        edid
    }

    #[test]
    fn hdr_needs_the_curve_and_the_colours() {
        // As an AOC monitor sends them.
        let (colors, curves): (&[u8], &[u8]) = (&[5, 0xef, 0x01], &[6, 0x07, 0x01, 0x65, 0x54, 0x26]);
        assert!(describes_hdr(&edid(&[colors, curves])));
        assert!(!describes_hdr(&edid(&[colors])));
        assert!(!describes_hdr(&edid(&[curves])));
        assert!(!describes_hdr(&edid(&[colors, &[6, 0x08, 0x01]])), "HLG alone");
        assert!(!describes_hdr(&edid(&[])));
    }

    #[test]
    fn broken_data_is_no_hdr() {
        let mut broken = edid(&[]);
        broken[130] = 255;
        broken[132..].fill(0xff);
        assert!(!describes_hdr(&broken));
        for length in [0, 1, 127, 128, 200] { assert!(!describes_hdr(&vec![0x02; length])); }
    }
}
