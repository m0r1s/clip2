//! Repeat frames for H.264.
//!
//! The recorder does not encode a frame when the screen did not change.
//! At save time this module puts a tiny "repeat the last picture" frame into
//! each empty place. Thus the file has a constant frame rate, and a still
//! screen costs no encoder work and almost no buffer RAM.
//!
//! A repeat frame is a P frame in which all blocks are "skipped". Each frame
//! in H.264 has a counter (`frame_num`). An added frame uses one number, so the
//! frames after it, up to the next keyframe, get a new number. The number has
//! a fixed size in bits, so the change is a simple overwrite.
//!
//! This works only for streams with one reference frame and the simple
//! picture order (type 2). `StreamInfo::parse` checks that. For other streams
//! the recorder encodes all frames, as before.

use crate::mp4::Frame;
use std::sync::Arc;

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let b = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(b as u32)
    }
    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Some(v)
    }
    /// Unsigned Exp-Golomb number.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.bits(zeros)?)
    }
}

#[derive(Default)]
struct BitWriter {
    data: Vec<u8>,
    used: u32,
}

impl BitWriter {
    fn bits(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            if self.used % 8 == 0 {
                self.data.push(0);
            }
            let last = self.data.len() - 1;
            self.data[last] |= (((v >> i) & 1) as u8) << (7 - self.used % 8);
            self.used += 1;
        }
    }
    fn ue(&mut self, v: u32) {
        let x = v + 1;
        let len = 32 - x.leading_zeros();
        self.bits(0, len - 1);
        self.bits(x, len);
    }
    /// The stop bit, then zeros up to the next byte.
    fn finish(mut self) -> Vec<u8> {
        self.bits(1, 1);
        self.data
    }
}

/// Remove the "emulation prevention" bytes (00 00 03 -> 00 00).
fn unescape(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// Add the "emulation prevention" bytes again.
fn escape(raw: &[u8], out: &mut Vec<u8>) {
    let mut zeros = 0;
    for &b in raw {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
}

/// What we must know about the stream to add repeat frames.
#[derive(Clone)]
pub struct StreamInfo {
    frame_num_bits: u32,
    macroblocks: u32,
    pps_id: u32,
    /// Our own picture parameter set for the repeat frames. It goes into the MP4 header.
    pub pps: Vec<u8>,
}

impl StreamInfo {
    /// `sps` and `pps` are the parameter sets of the encoder. Returns None when
    /// repeat frames are not possible for this stream.
    pub fn parse(sps: &[u8], pps: &[u8]) -> Option<StreamInfo> {
        let raw = unescape(sps);
        let mut r = BitReader { data: &raw, pos: 8 };
        let profile = r.bits(8)?;
        r.bits(16)?;
        let sps_id = r.ue()?;
        if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile) {
            if r.ue()? == 3 {
                r.bit()?;
            }
            r.ue()?;
            r.ue()?;
            r.bit()?;
            if r.bit()? != 0 {
                return None; // scaling lists
            }
        }
        let frame_num_bits = r.ue()? + 4;
        if r.ue()? != 2 {
            return None; // picture order type
        }
        if r.ue()? != 1 {
            return None; // more than one reference frame
        }
        r.bit()?;
        let width = r.ue()? + 1;
        let height = r.ue()? + 1;
        if r.bit()? != 1 {
            return None; // interlaced
        }
        let raw_pps = unescape(pps);
        let mut p = BitReader { data: &raw_pps, pos: 8 };
        let their_id = p.ue()?;
        if p.ue()? != sps_id {
            return None;
        }
        let pps_id = their_id + 1;

        // Our parameter set: simple entropy coding (CAVLC), so a repeat frame needs no arithmetic coder.
        let mut w = BitWriter::default();
        w.ue(pps_id);
        w.ue(sps_id);
        w.bits(0, 1); // entropy_coding_mode_flag: CAVLC
        w.bits(0, 1); // bottom_field_pic_order_in_frame_present_flag
        w.ue(0); // num_slice_groups_minus1
        w.ue(0); // num_ref_idx_l0_default_active_minus1
        w.ue(0); // num_ref_idx_l1_default_active_minus1
        w.bits(0, 1); // weighted_pred_flag
        w.bits(0, 2); // weighted_bipred_idc
        w.ue(0); // pic_init_qp_minus26 (signed 0)
        w.ue(0); // pic_init_qs_minus26
        w.ue(0); // chroma_qp_index_offset
        w.bits(1, 1); // deblocking_filter_control_present_flag
        w.bits(0, 1); // constrained_intra_pred_flag
        w.bits(0, 1); // redundant_pic_cnt_present_flag
        let mut nal = vec![0x68]; // reference, type 8
        escape(&w.finish(), &mut nal);
        Some(StreamInfo { frame_num_bits, macroblocks: width * height, pps_id, pps: nal })
    }

    fn max_frame_num(&self) -> u32 {
        1 << self.frame_num_bits
    }

    /// A frame that repeats the picture before it. In MP4 form (4-byte length first).
    fn repeat_frame(&self, frame_num: u32) -> Arc<[u8]> {
        let mut w = BitWriter::default();
        w.ue(0); // first_mb_in_slice
        w.ue(5); // slice_type: P
        w.ue(self.pps_id);
        w.bits(frame_num, self.frame_num_bits);
        w.bits(0, 1); // num_ref_idx_active_override_flag
        w.bits(0, 1); // ref_pic_list_modification_flag_l0
        w.bits(0, 1); // adaptive_ref_pic_marking_mode_flag
        w.ue(0); // slice_qp_delta (signed 0)
        w.ue(1); // disable_deblocking_filter_idc: no filter, an exact copy
        w.ue(self.macroblocks); // mb_skip_run: all blocks
        let mut nal = vec![0x41]; // reference, type 1
        escape(&w.finish(), &mut nal);
        let mut out = Vec::with_capacity(nal.len() + 4);
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(&nal);
        Arc::from(out)
    }

    /// Give a new frame number to all slices of one frame. Returns None when the frame is not as expected.
    fn renumber(&self, data: &[u8], frame_num: u32) -> Option<Arc<[u8]>> {
        let mut out = Vec::with_capacity(data.len() + 8);
        let mut i = 0;
        while i + 4 <= data.len() {
            let len = u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as usize;
            let nal = data.get(i + 4..i + 4 + len)?;
            i += 4 + len;
            if nal.is_empty() || nal[0] & 0x1f != 1 {
                out.extend_from_slice(&(len as u32).to_be_bytes());
                out.extend_from_slice(nal);
                continue;
            }
            let mut raw = unescape(nal);
            let mut r = BitReader { data: &raw, pos: 8 };
            r.ue()?; // first_mb_in_slice
            r.ue()?; // slice_type
            r.ue()?; // pic_parameter_set_id
            let pos = r.pos;
            r.bits(self.frame_num_bits)?;
            for b in 0..self.frame_num_bits {
                let bit = ((frame_num >> (self.frame_num_bits - 1 - b)) & 1) as u8;
                let (byte, shift) = ((pos + b as usize) / 8, 7 - (pos + b as usize) % 8);
                raw[byte] = (raw[byte] & !(1 << shift)) | (bit << shift);
            }
            let start = out.len();
            out.extend_from_slice(&[0; 4]);
            escape(&raw, &mut out);
            let n = (out.len() - start - 4) as u32;
            out[start..start + 4].copy_from_slice(&n.to_be_bytes());
        }
        Some(Arc::from(out))
    }
}

/// Gives one frame for each 1/fps, from the frames that the encoder made. It works on a clip, and on a recording that
/// is still going on.
pub struct Filler {
    info: StreamInfo,
    frame_num: u32,
    /// Repeat frames came before, so the frames up to the next keyframe need new numbers.
    shifted: bool,
    /// The number of the next frame.
    next: u64,
    /// Show the keyframe of a still screen again after this number of frames, so a jump in a long file stays fast.
    /// 0 = never.
    again: u64,
    /// The keyframe that is on the screen now, and its number.
    still: Option<(crate::ring::Data, u64)>,
}

impl Filler {
    pub fn new(info: StreamInfo, again: u64) -> Filler {
        Filler { info, frame_num: 0, shifted: false, next: 0, again, still: None }
    }

    /// The next frame of the encoder. The places before it get repeat frames.
    pub fn push(&mut self, f: &Frame, out: &mut Vec<Frame>) {
        if self.next > 0 {
            self.to(f.index, out);
        }
        let mut data = f.data.clone();
        if f.key {
            self.frame_num = 0;
            self.shifted = false;
        } else {
            self.frame_num = (self.frame_num + 1) % self.info.max_frame_num();
            if self.shifted {
                // When the disk gives nothing, the save tells it.
                if let Some(d) = f.data.read().ok().and_then(|d| self.info.renumber(&d, self.frame_num)) {
                    data = d.into();
                }
            }
        }
        self.still = (f.key && self.again > 0).then(|| (f.data.clone(), f.index));
        self.next = f.index + 1;
        out.push(Frame { data, key: f.key, index: f.index });
    }

    /// The screen did not change up to frame `end` (not included).
    pub fn to(&mut self, end: u64, out: &mut Vec<Frame>) {
        while self.next < end {
            let index = self.next;
            self.next += 1;
            self.shifted = true;
            if let Some((data, at)) = self.still.as_mut().filter(|s| index - s.1 >= self.again) {
                *at = index;
                self.frame_num = 0;
                out.push(Frame { data: data.clone(), key: true, index });
                continue;
            }
            self.frame_num = (self.frame_num + 1) % self.info.max_frame_num();
            out.push(Frame { data: self.info.repeat_frame(self.frame_num).into(), key: false, index });
        }
    }
}

/// When the screen did not change between the keyframe and the wanted start,
/// the keyframe can be the picture at the start. The frames between are not necessary.
pub fn first_index(frames: &[Frame], start: u64, end: u64) -> u64 {
    let first = frames[0].index;
    if start > first && frames.get(1).map_or(true, |f| f.index > start) {
        return start.min(end.saturating_sub(1)).max(first);
    }
    first
}

/// Make the final frame list of a clip: one frame for each 1/fps from the first frame to `end` (not included).
/// `frames` are the encoded frames (the first is a keyframe). `start` is the wanted first frame number.
/// Without `info` the list is returned as it is, and missing frames stay missing.
pub fn fill(mut frames: Vec<Frame>, start: u64, end: u64, info: Option<&StreamInfo>) -> Vec<Frame> {
    let Some(info) = info else { return frames };
    if frames.is_empty() {
        return frames;
    }
    let mut out = Vec::with_capacity((end.saturating_sub(frames[0].index)) as usize + 1);
    frames[0].index = first_index(&frames, start, end);
    let mut filler = Filler::new(info.clone(), 0);
    frames.iter().for_each(|f| filler.push(f, &mut out));
    filler.to(end, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `fill` as it was before `Filler`, all frames at the same time.
    fn old(frames: &[Frame], start: u64, end: u64, info: &StreamInfo) -> Vec<Frame> {
        let mut out = vec![];
        let mut first = frames[0].index;
        if start > first && frames.get(1).map_or(true, |f| f.index > start) {
            first = start.min(end.saturating_sub(1)).max(first);
        }
        let (mut num, mut shifted) = (0u32, false);
        for (i, f) in frames.iter().enumerate() {
            let index = if i == 0 { first } else { f.index };
            if f.key {
                (num, shifted) = (0, false);
                out.push(Frame { data: f.data.clone(), key: true, index });
            } else {
                num = (num + 1) % info.max_frame_num();
                let new = if shifted { f.data.read().ok().and_then(|d| info.renumber(&d, num)) } else { None };
                out.push(Frame { data: new.map_or(f.data.clone(), |d| d.into()), key: false, index });
            }
            for missing in index + 1..frames.get(i + 1).map_or(end, |n| n.index) {
                num = (num + 1) % info.max_frame_num();
                shifted = true;
                out.push(Frame { data: info.repeat_frame(num).into(), key: false, index: missing });
            }
        }
        out
    }

    #[test]
    fn filler_is_the_same_as_before() {
        let sps = [0x67, 0x64, 0x00, 0x2a, 0xac, 0x2b, 0x40, 0x3c, 0x01, 0x13, 0xf2, 0xe0, 0x2d, 0x40, 0x00, 0x00, 0x50, 0x00, 0x00, 0x3e, 0x80, 0x00, 0x1d, 0x4c, 0x00, 0xf1, 0xc2, 0xaa];
        let info = StreamInfo::parse(&sps, &[0x68, 0xee, 0x3c, 0xb0]).expect("info");
        let mut seed = 7u32;
        let mut dice = |n: u32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 16) % n
        };
        let same = |a: &[Frame], b: &[Frame]| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.index == b.index && a.key == b.key && a.data.read().unwrap()[..] == b.data.read().unwrap()[..]);
        for _ in 0..300 {
            let (mut frames, mut at, mut num) = (vec![], 100 + dice(50) as u64, 0);
            for i in 0..1 + dice(80) {
                let key = i == 0 || dice(20) == 0;
                num = if key { 0 } else { num + 1 };
                frames.push(Frame { data: info.repeat_frame(num).into(), key, index: at });
                at += 1 + if dice(3) == 0 { dice(30) as u64 } else { 0 };
            }
            let (start, end) = (frames[0].index + dice(12) as u64, at + dice(9) as u64);
            let want = old(&frames, start, end, &info);
            assert!(same(&fill(frames.clone(), start, end, Some(&info)), &want));
            // A recording gets the frames in pieces.
            let mut part = frames.clone();
            part[0].index = first_index(&part, start, end);
            let (mut f, mut out) = (Filler::new(info.clone(), 0), vec![]);
            for x in &part {
                f.push(x, &mut out);
                f.to((x.index + dice(4) as u64).min(part.iter().map(|p| p.index).find(|i| *i > x.index).unwrap_or(end)), &mut out);
            }
            f.to(end, &mut out);
            assert!(same(&out, &want));
        }
    }
}
