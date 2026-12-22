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

/// Make the final frame list of a clip: one frame for each 1/fps from the first frame to `end` (not included).
/// `frames` are the encoded frames (the first is a keyframe). `start` is the wanted first frame number.
/// Without `info` the list is returned as it is, and missing frames stay missing.
pub fn fill(frames: Vec<Frame>, start: u64, end: u64, info: Option<&StreamInfo>) -> Vec<Frame> {
    let Some(info) = info else { return frames };
    if frames.is_empty() {
        return frames;
    }
    let mut out = Vec::with_capacity((end.saturating_sub(frames[0].index)) as usize + 1);
    // When the screen did not change between the keyframe and the wanted start,
    // the keyframe can be the picture at the start. The frames between are not necessary.
    let mut first = frames[0].index;
    if start > first && frames.get(1).map_or(true, |f| f.index > start) {
        first = start.min(end.saturating_sub(1)).max(first);
    }
    let mut frame_num = 0u32;
    let mut shifted = false;
    for (i, f) in frames.iter().enumerate() {
        let index = if i == 0 { first } else { f.index };
        if f.key {
            frame_num = 0;
            shifted = false;
            out.push(Frame { data: f.data.clone(), key: true, index });
        } else {
            frame_num = (frame_num + 1) % info.max_frame_num();
            let data = if shifted {
                // When the disk gives nothing, the save tells it.
                match f.data.read().ok().and_then(|d| info.renumber(&d, frame_num)) {
                    Some(d) => d.into(),
                    None => f.data.clone(),
                }
            } else {
                f.data.clone()
            };
            out.push(Frame { data, key: false, index });
        }
        let next = frames.get(i + 1).map_or(end, |n| n.index);
        for missing in index + 1..next {
            frame_num = (frame_num + 1) % info.max_frame_num();
            shifted = true;
            out.push(Frame { data: info.repeat_frame(frame_num).into(), key: false, index: missing });
        }
    }
    out
}
