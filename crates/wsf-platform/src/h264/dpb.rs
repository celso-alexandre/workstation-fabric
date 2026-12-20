//! The parts of H.264's decoding process that VA-API leaves to the
//! application (8.2), for frames: picture order counts, the frames kept for
//! reference with their marking, gaps in `frame_num`, and the reference lists
//! of P slices. Each frame from a peer becomes a [`Plan`] for the decoder, or
//! is refused; after a refusal everything is forgotten, and the next IDR
//! picture with its parameter sets starts again.

use std::ops::Range;
use std::sync::Arc;

use wsf_core::Result;
use wsf_core::video::Codec;

use super::syntax::{self, Marking, Mmco, Pps, Sets, Slice, Sps, damage};
use crate::bitstream;

/// The most slices of one frame: one per row of macroblocks at 4096 rows.
pub const MAX_SLICES: usize = 256;

/// How a frame is kept for reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    Short,
    /// With its `LongTermFrameIdx`.
    Long(u32),
}

/// A frame kept for reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// Of the decoder's surfaces, `0..Plan::surfaces`.
    pub surface: usize,
    pub frame_num: u32,
    pub kept: Kept,
    /// Made up for a gap in `frame_num` (8.2.5.2); its surface holds an
    /// older picture, or none.
    pub non_existing: bool,
    /// Top and bottom field order counts.
    pub poc: [i32; 2],
}

impl Frame {
    /// VA-API's `frame_idx`: `frame_num`, or `LongTermFrameIdx`.
    pub fn frame_idx(&self) -> u32 {
        match self.kept {
            Kept::Short => self.frame_num,
            Kept::Long(index) => index,
        }
    }
}

/// The picture being decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Current {
    pub surface: usize,
    pub frame_num: u32,
    pub poc: [i32; 2],
    pub reference: bool,
}

/// A slice to decode.
#[derive(Debug)]
pub struct Planned {
    pub header: Slice,
    /// `RefPicList0`, as long as the slice says; empty for I slices.
    pub list0: Vec<Frame>,
    /// The whole unit in [`Plan::units`], header byte first.
    pub nal: Range<usize>,
}

/// What the decoder needs for one frame.
#[derive(Debug)]
pub struct Plan {
    pub sps: Arc<Sps>,
    pub pps: Arc<Pps>,
    /// Surfaces the decoder keeps: one per frame kept, one to decode into.
    pub surfaces: usize,
    pub current: Current,
    /// The frames kept before this picture's marking.
    pub refs: Vec<Frame>,
    pub slices: Vec<Planned>,
    /// The frame's units other than parameter sets, each behind its length
    /// of 4 bytes.
    pub units: Vec<u8>,
}

/// What the order count of a frame depends on (8.2.1).
#[derive(Default)]
struct Counted {
    idr: bool,
    reference: bool,
    frame_num: u32,
    lsb: u32,
    delta_bottom: i32,
    delta: [i32; 2],
}

/// An order count and what the next picture's derives from.
struct Order {
    poc: [i32; 2],
    msb: i64,
    offset: i64,
}

/// The state of a stream between frames.
#[derive(Debug, Default)]
pub struct Stream {
    sets: Sets,
    /// The sequence since the last IDR picture.
    active: Option<Arc<Sps>>,
    dpb: Vec<Frame>,
    /// `MaxLongTermFrameIdx`; `None`: no long-term frame indices.
    max_long: Option<u32>,
    prev_ref_frame_num: u32,
    // For order counts of type 0: of the previous reference picture.
    prev_msb: i64,
    prev_lsb: i64,
    // For types 1 and 2: of the previous picture.
    prev_offset: i64,
    prev_frame_num: u32,
    /// The surfaces a picture was decoded into, a bit each: made-up frames
    /// sit on others too. The decoder keeps its surfaces while the coded size
    /// and their number stay, and makes new ones when either changes or the
    /// stream is reset, as this assumes.
    written: u32,
}

/// `FrameNumWrap`, and `PicNum` of a frame (8.2.4.1).
fn wrap(frame_num: u32, current: u32, max: i64) -> i64 {
    match frame_num > current {
        true => i64::from(frame_num) - max,
        false => i64::from(frame_num),
    }
}

/// Surfaces for a sequence: one for each frame kept, one for the picture.
fn pool(sps: &Sps) -> usize {
    sps.max_num_ref_frames.max(1) as usize + 1
}

/// The units of `data`, each behind its length of 4 bytes.
fn units(data: &[u8]) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let length = data.get(at..at + 4)?;
        let start = at + 4;
        let end = start + u32::from_be_bytes(length.try_into().ok()?) as usize;
        at = end;
        (end <= data.len()).then_some(start..end)
    })
}

impl Stream {
    /// The plan for a frame, which comes from a peer. On an error everything
    /// is forgotten: the next IDR picture with its parameter sets starts
    /// again.
    pub fn frame(&mut self, data: &[u8]) -> Result<Plan> {
        let plan = self.plan(data);
        if plan.is_err() {
            self.reset();
        }
        plan
    }

    pub fn reset(&mut self) {
        *self = Stream::default();
    }

    /// The frames kept now.
    #[cfg(test)]
    pub fn kept(&self) -> &[Frame] {
        &self.dpb
    }

    fn plan(&mut self, data: &[u8]) -> Result<Plan> {
        let split = bitstream::split(data, Codec::H264)?;
        for set in &split.parameter_sets {
            self.sets.add(set)?;
        }
        let units_data = split.data;
        let mut slices: Vec<(Slice, Range<usize>)> = Vec::new();
        let mut seen = 0;
        for nal in units(&units_data) {
            let unit = &units_data[nal.clone()];
            let header = *unit.first().ok_or_else(|| damage("an empty unit"))?;
            if header & 0x80 != 0 {
                return Err(damage("a unit with its forbidden bit set"));
            }
            match header & 31 {
                1 | 5 => {
                    seen += 1;
                    if seen > MAX_SLICES {
                        return Err(damage(format!("more than {MAX_SLICES} slices")));
                    }
                    let slice = syntax::slice(unit, &self.sets)?;
                    // Redundant slices repeat a primary one, which is there.
                    if slice.redundant_pic_cnt == 0 {
                        slices.push((slice, nal));
                    }
                }
                2..=4 => return Err(damage("data partitioning")),
                14 | 15 | 20 | 21 => return Err(damage("an MVC or SVC unit")),
                // SEI, delimiters, ends, filler and reserved types.
                _ => {}
            }
        }
        let first = match slices.first() {
            Some((first, _)) => first.clone(),
            None => return Err(damage("a frame without a picture")),
        };
        if slices.iter().any(|(slice, _)| !first.same_picture(slice)) {
            return Err(damage("slices of more than one picture"));
        }
        if slices
            .windows(2)
            .any(|w| w[1].0.first_mb <= w[0].0.first_mb)
        {
            return Err(damage("slices out of order"));
        }
        let (sps, pps) = self.sets.get(first.pps_id)?;
        if first.idr {
            self.start(sps.clone());
        } else {
            match &self.active {
                None => return Err(damage("a picture before the first IDR picture")),
                Some(active) if **active != *sps => {
                    return Err(damage("a new sequence without an IDR picture"));
                }
                Some(_) => {}
            }
            self.fill_gap(&sps, first.frame_num)?;
            self.check_frame_num(first.frame_num)?;
        }
        let counted = Counted {
            idr: first.idr,
            reference: first.nal_ref_idc != 0,
            frame_num: first.frame_num,
            lsb: first.poc_lsb,
            delta_bottom: first.delta_poc_bottom,
            delta: first.delta_poc,
        };
        let order = self.order(&sps, &counted)?;
        let current = Current {
            surface: self.free_surface(&sps)?,
            frame_num: first.frame_num,
            poc: order.poc,
            reference: counted.reference,
        };
        let mut planned = Vec::with_capacity(slices.len());
        for (header, nal) in slices {
            let list0 = match header.slice_type {
                0 => self.list0(&sps, &header)?,
                _ => Vec::new(),
            };
            // A made-up frame on a surface nothing was decoded into would
            // let the slice predict from memory the decoder never wrote.
            let unwritten = |f: &Frame| f.non_existing && self.written & 1 << f.surface == 0;
            if list0.iter().any(unwritten) {
                return Err(damage("a P slice that refers to a frame never decoded"));
            }
            planned.push(Planned { header, list0, nal });
        }
        // At most 17 surfaces.
        self.written |= 1 << current.surface;
        let refs = self.dpb.clone();
        self.mark(&sps, &first, current, &order)?;
        Ok(Plan {
            surfaces: pool(&sps),
            sps,
            pps,
            current,
            refs,
            slices: planned,
            units: units_data,
        })
    }

    /// An IDR picture: a new sequence, nothing kept (8.2.5.1).
    fn start(&mut self, sps: Arc<Sps>) {
        let shape = |s: &Sps| (s.width_mbs, s.height_mbs, pool(s));
        let written = match &self.active {
            Some(active) if shape(active) == shape(&sps) => self.written,
            _ => 0,
        };
        *self = Stream {
            sets: std::mem::take(&mut self.sets),
            active: Some(sps),
            written,
            ..Stream::default()
        };
    }

    /// Two short-term frames with one `frame_num` would have one `PicNum`.
    fn check_frame_num(&self, frame_num: u32) -> Result<()> {
        match self
            .dpb
            .iter()
            .any(|f| f.kept == Kept::Short && f.frame_num == frame_num)
        {
            true => Err(damage("two short-term frames with one frame_num")),
            false => Ok(()),
        }
    }

    /// Frames that never came (8.2.5.2), whatever the sequence allows: after
    /// a refresh from an older frame (D44) a gap is expected. Only the last
    /// ones the window keeps are made: the others would be dropped again.
    fn fill_gap(&mut self, sps: &Sps, frame_num: u32) -> Result<()> {
        let max = 1 << sps.log2_max_frame_num;
        let next = (self.prev_ref_frame_num + 1) % max;
        if frame_num == self.prev_ref_frame_num || frame_num == next {
            return Ok(());
        }
        let missing = (frame_num + max - next) % max;
        let window = sps.max_num_ref_frames.max(1);
        for k in missing.saturating_sub(window)..missing {
            let unused = (next + k) % max;
            self.check_frame_num(unused)?;
            self.sliding_window(sps, unused)?;
            let counted = Counted {
                reference: true,
                frame_num: unused,
                ..Counted::default()
            };
            // Type 0 has no count for frames that never came.
            let order = match sps.poc_type {
                0 => Order {
                    poc: [0; 2],
                    msb: 0,
                    offset: 0,
                },
                _ => self.order(sps, &counted)?,
            };
            let surface = self.free_surface(sps)?;
            self.dpb.push(Frame {
                surface,
                frame_num: unused,
                kept: Kept::Short,
                non_existing: true,
                poc: order.poc,
            });
            self.prev_ref_frame_num = unused;
            self.prev_frame_num = unused;
            self.prev_offset = order.offset;
        }
        Ok(())
    }

    /// Picture order count (8.2.1), in `i64` and checked.
    fn order(&self, sps: &Sps, picture: &Counted) -> Result<Order> {
        let out_of_range = || damage("a picture order count out of range");
        let max_frame_num = 1_i64 << sps.log2_max_frame_num;
        let frame_num = i64::from(picture.frame_num);
        let offset = match (picture.idr, self.prev_frame_num > picture.frame_num) {
            (true, _) => 0,
            (false, true) => self
                .prev_offset
                .checked_add(max_frame_num)
                .ok_or_else(out_of_range)?,
            (false, false) => self.prev_offset,
        };
        let add = |a: i64, b: i64| a.checked_add(b).ok_or_else(out_of_range);
        let mut msb = 0;
        let (top, bottom) = match sps.poc_type {
            0 => {
                let max_lsb = 1_i64 << sps.log2_max_poc_lsb;
                let lsb = i64::from(picture.lsb);
                let (prev_msb, prev_lsb) = match picture.idr {
                    true => (0, 0),
                    false => (self.prev_msb, self.prev_lsb),
                };
                msb = if lsb < prev_lsb && prev_lsb - lsb >= max_lsb / 2 {
                    add(prev_msb, max_lsb)?
                } else if lsb > prev_lsb && lsb - prev_lsb > max_lsb / 2 {
                    add(prev_msb, -max_lsb)?
                } else {
                    prev_msb
                };
                let top = add(msb, lsb)?;
                (top, add(top, picture.delta_bottom.into())?)
            }
            1 => {
                let cycle = &sps.offset_for_ref_frame;
                let length = cycle.len() as i64;
                let mut absolute = match length {
                    0 => 0,
                    _ => add(offset, frame_num)?,
                };
                if !picture.reference && absolute > 0 {
                    absolute -= 1;
                }
                // At most 255 values of 31 bits each: no overflow.
                let sum = |offsets: &[i32]| offsets.iter().map(|&o| i64::from(o)).sum::<i64>();
                let mut expected = 0;
                if absolute > 0 {
                    let (cycles, within) = ((absolute - 1) / length, (absolute - 1) % length);
                    let whole = cycles.checked_mul(sum(cycle)).ok_or_else(out_of_range)?;
                    expected = add(whole, sum(&cycle[..=within as usize]))?;
                }
                if !picture.reference {
                    expected = add(expected, sps.offset_for_non_ref_pic.into())?;
                }
                let top = add(expected, picture.delta[0].into())?;
                let bottom = add(top, sps.offset_for_top_to_bottom_field.into())?;
                (top, add(bottom, picture.delta[1].into())?)
            }
            _ => {
                let temp = match picture.idr {
                    true => 0,
                    false => {
                        let doubled = add(offset, frame_num)?
                            .checked_mul(2)
                            .ok_or_else(out_of_range)?;
                        doubled - i64::from(!picture.reference)
                    }
                };
                (temp, temp)
            }
        };
        let fits = |value: i64| i32::try_from(value).map_err(|_| out_of_range());
        Ok(Order {
            poc: [fits(top)?, fits(bottom)?],
            msb,
            offset,
        })
    }

    /// The first surface that no kept frame holds.
    fn free_surface(&self, sps: &Sps) -> Result<usize> {
        (0..pool(sps))
            .find(|&s| self.dpb.iter().all(|f| f.surface != s))
            .ok_or_else(|| damage("no free surface"))
    }

    /// Drops the oldest short-term frame when the buffer is full (8.2.5.3).
    fn sliding_window(&mut self, sps: &Sps, frame_num: u32) -> Result<()> {
        if self.dpb.len() < sps.max_num_ref_frames.max(1) as usize {
            return Ok(());
        }
        let max = 1 << sps.log2_max_frame_num;
        let oldest = (self.dpb.iter().enumerate())
            .filter(|(_, f)| f.kept == Kept::Short)
            .min_by_key(|(_, f)| wrap(f.frame_num, frame_num, max))
            .map(|(i, _)| i)
            .ok_or_else(|| damage("a buffer full of long-term frames"))?;
        self.dpb.remove(oldest);
        Ok(())
    }

    /// `RefPicList0` of a P slice (8.2.4.2.1, 8.2.4.3).
    fn list0(&self, sps: &Sps, slice: &Slice) -> Result<Vec<Frame>> {
        let max = 1_i64 << sps.log2_max_frame_num;
        let current = slice.frame_num;
        let pic_num = |f: &Frame| wrap(f.frame_num, current, max);
        let mut short: Vec<Frame> = self
            .dpb
            .iter()
            .filter(|f| f.kept == Kept::Short)
            .copied()
            .collect();
        short.sort_by_key(|f| std::cmp::Reverse(pic_num(f)));
        let mut long: Vec<Frame> = self
            .dpb
            .iter()
            .filter(|f| f.kept != Kept::Short)
            .copied()
            .collect();
        long.sort_by_key(Frame::frame_idx);
        let count = slice.num_ref_idx_l0_active as usize;
        // One more entry while the list is modified.
        let mut list: Vec<Option<Frame>> = short.into_iter().chain(long).map(Some).collect();
        list.truncate(count);
        list.resize(count + 1, None);
        let (mut predicted, mut index) = (i64::from(current), 0);
        for &(idc, value) in &slice.modifications {
            // A long-term frame by `LongTermPicNum`, or a short-term one by
            // `PicNum`.
            let (long, number) = if idc == 2 {
                (true, i64::from(value))
            } else {
                let difference = i64::from(value) + 1;
                predicted = match idc {
                    0 if predicted - difference < 0 => predicted - difference + max,
                    0 => predicted - difference,
                    _ if predicted + difference >= max => predicted + difference - max,
                    _ => predicted + difference,
                };
                match predicted > i64::from(current) {
                    true => (false, predicted - max),
                    false => (false, predicted),
                }
            };
            let named = |f: &Frame| match f.kept {
                Kept::Long(i) => long && i64::from(i) == number,
                Kept::Short => !long && pic_num(f) == number,
            };
            let target = self.dpb.iter().find(|f| named(f));
            let target =
                *target.ok_or_else(|| damage("a list modification that names no frame"))?;
            list.insert(index, Some(target));
            list.truncate(count + 1);
            index += 1;
            // The frame moved forward leaves its place further back.
            let rest: Vec<Option<Frame>> = list
                .drain(index..)
                .filter(|f| !f.as_ref().is_some_and(named))
                .collect();
            list.extend(rest);
            list.resize(count + 1, None);
        }
        list.truncate(count);
        list.into_iter()
            .map(|f| f.ok_or_else(|| damage("a reference list entry that names no frame")))
            .collect()
    }

    /// Marks the frames kept after a reference picture (8.2.5), keeps it,
    /// and sets what the next picture's order count derives from.
    fn mark(&mut self, sps: &Sps, slice: &Slice, current: Current, order: &Order) -> Result<()> {
        let max = 1 << sps.log2_max_frame_num;
        let pic_num = |difference: u32| i64::from(current.frame_num) - i64::from(difference) - 1;
        let mut kept = Some(Kept::Short);
        let mut reset = false;
        match &slice.marking {
            Marking::None => kept = None,
            // Nothing is kept since the picture started.
            Marking::Idr { long_term: true } => {
                self.max_long = Some(0);
                kept = Some(Kept::Long(0));
            }
            Marking::Idr { long_term: false } => self.max_long = None,
            Marking::Window => self.sliding_window(sps, current.frame_num)?,
            Marking::Adaptive(operations) => {
                for &operation in operations {
                    match operation {
                        Mmco::ForgetShort(difference) => {
                            let i = self.short(pic_num(difference), current.frame_num, max)?;
                            self.dpb.remove(i);
                        }
                        Mmco::ForgetLong(number) => {
                            let i = self.dpb.iter().position(|f| f.kept == Kept::Long(number));
                            let i =
                                i.ok_or_else(|| damage("a marking that names no long-term frame"))?;
                            self.dpb.remove(i);
                        }
                        Mmco::ShortToLong(difference, index) => {
                            self.check_long_index(index)?;
                            let i = self.short(pic_num(difference), current.frame_num, max)?;
                            let frame = self.dpb.remove(i);
                            self.dpb.retain(|f| f.kept != Kept::Long(index));
                            self.dpb.push(Frame {
                                kept: Kept::Long(index),
                                ..frame
                            });
                        }
                        Mmco::MaxLong(plus1) => {
                            if plus1 > sps.max_num_ref_frames {
                                return Err(damage("max_long_term_frame_idx_plus1 out of range"));
                            }
                            self.dpb
                                .retain(|f| !matches!(f.kept, Kept::Long(index) if index >= plus1));
                            self.max_long = plus1.checked_sub(1);
                        }
                        Mmco::ForgetAll => {
                            self.dpb.clear();
                            self.max_long = None;
                            reset = true;
                        }
                        Mmco::CurrentToLong(index) => {
                            self.check_long_index(index)?;
                            self.dpb.retain(|f| f.kept != Kept::Long(index));
                            kept = Some(Kept::Long(index));
                        }
                    }
                }
            }
        }
        // After operation 5 the picture counts as frame_num 0 and its order
        // counts start from 0 (8.2.1).
        let (mut frame_num, mut poc) = (current.frame_num, current.poc);
        if reset {
            let least = i64::from(poc[0].min(poc[1]));
            let shift = |count: i32| {
                i32::try_from(i64::from(count) - least)
                    .map_err(|_| damage("a picture order count out of range"))
            };
            poc = [shift(poc[0])?, shift(poc[1])?];
            frame_num = 0;
        }
        // A sequence that keeps no frames has I slices only (`syntax` refuses
        // P slices there), so VA-API never sees a frame it was told is not
        // kept.
        if let Some(kept) = kept.filter(|_| sps.max_num_ref_frames > 0) {
            if self.dpb.len() >= sps.max_num_ref_frames as usize {
                return Err(damage("more reference frames than the sequence keeps"));
            }
            self.dpb.push(Frame {
                surface: current.surface,
                frame_num,
                kept,
                non_existing: false,
                poc,
            });
        }
        if current.reference {
            self.prev_ref_frame_num = frame_num;
            (self.prev_msb, self.prev_lsb) = match reset {
                true => (0, poc[0].into()),
                false => (order.msb, slice.poc_lsb.into()),
            };
        }
        self.prev_frame_num = frame_num;
        self.prev_offset = if reset { 0 } else { order.offset };
        Ok(())
    }

    /// The short-term frame with `PicNum` `pic_num`.
    fn short(&self, pic_num: i64, current: u32, max: i64) -> Result<usize> {
        (self.dpb.iter())
            .position(|f| f.kept == Kept::Short && wrap(f.frame_num, current, max) == pic_num)
            .ok_or_else(|| damage("a marking that names no short-term frame"))
    }

    fn check_long_index(&self, index: u32) -> Result<()> {
        match self.max_long {
            Some(max) if index <= max => Ok(()),
            _ => Err(damage("a long-term frame index above the maximum")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::h264::syntax::tests::{Head, Pic, Seq};
    use crate::h264::va;

    fn annex_b(units: &[Vec<u8>]) -> Vec<u8> {
        units
            .iter()
            .flat_map(|u| [&[0, 0, 0, 1][..], u].concat())
            .collect()
    }

    /// A stream written and decoded as it goes.
    struct Run {
        stream: Stream,
        seq: Seq,
        pic: Pic,
    }

    impl Run {
        fn new(seq: Seq, pic: Pic) -> Run {
            Run {
                stream: Stream::default(),
                seq,
                pic,
            }
        }

        /// IDR frames bring their parameter sets.
        fn frame(&self, head: &Head) -> Vec<u8> {
            let slice = head.write(&self.seq, &self.pic).0;
            match head.idr {
                true => annex_b(&[self.seq.sps(), self.pic.pps(), slice]),
                false => annex_b(&[slice]),
            }
        }

        fn feed(&mut self, head: &Head) -> Result<Plan> {
            let data = self.frame(head);
            self.stream.frame(&data)
        }

        fn poc(&mut self, head: &Head) -> [i32; 2] {
            self.feed(head).unwrap().current.poc
        }

        /// The frames kept: `frame_num` and how, in order of `frame_num`.
        fn kept(&self) -> Vec<(u32, Kept)> {
            let mut kept: Vec<_> = (self.stream.kept().iter())
                .map(|f| (f.frame_num, f.kept))
                .collect();
            kept.sort_by_key(|&(n, _)| n);
            kept
        }
    }

    fn non_reference(head: Head) -> Head {
        Head {
            nal_ref_idc: 0,
            marking: Marking::None,
            ..head
        }
    }

    fn adaptive(frame_num: u32, operations: &[Mmco]) -> Head {
        Head {
            marking: Marking::Adaptive(operations.to_vec()),
            ..Head::p(frame_num)
        }
    }

    use Kept::{Long, Short};

    /// Type 0: the most significant part follows the lsb across wraps
    /// (8.2.1.1).
    #[test]
    fn order_counts_of_type_0_carry_over_the_lsb() {
        let seq = Seq {
            log2_poc_lsb: 4,
            ..Seq::default()
        };
        let pic = Pic {
            bottom_present: true,
            ..Pic::default()
        };
        let mut run = Run::new(seq, pic);
        assert_eq!(run.poc(&Head::default()), [0, 0]);
        // Four bits of lsb: twice the frame number wraps every eight frames.
        for n in 1..40 {
            let head = Head {
                delta_bottom: 1,
                ..Head::p(n)
            };
            let count = 2 * n as i32;
            assert_eq!(run.poc(&head), [count, count + 1], "frame {n}");
        }
        // Back by less than half the range: the same most significant part.
        let back = Head {
            poc_lsb: 2 * 40 - 6,
            ..Head::p(40)
        };
        assert_eq!(run.poc(&back)[0], 74);
        // A non-reference picture leaves the lsb the next one compares with.
        let none = non_reference(Head {
            poc_lsb: 2 * 40 + 8,
            ..Head::p(41)
        });
        assert_eq!(run.poc(&none)[0], 72);
        assert_eq!(run.poc(&Head::p(41))[0], 82);
    }

    /// Type 1: the expected count from the cycle of offsets (8.2.1.2).
    #[test]
    fn order_counts_of_type_1_follow_the_cycle() {
        let seq = Seq {
            poc_type: 1,
            cycle: vec![3, 5],
            non_ref_offset: -1,
            top_to_bottom: 2,
            ..Seq::default()
        };
        let mut run = Run::new(seq, Pic::default());
        assert_eq!(run.poc(&Head::default()), [0, 2]);
        let mut top = |head: Head| run.poc(&head)[0];
        // Reference frame k: (k - 1) / 2 whole cycles of 8, then 3, or 3 + 5.
        assert_eq!(top(Head::p(1)), 3);
        assert_eq!(top(Head::p(2)), 8);
        // A non-reference frame counts one frame less and its own offset.
        assert_eq!(top(non_reference(Head::p(3))), 8 - 1);
        assert_eq!(top(Head::p(3)), 11);
        assert_eq!(
            top(Head {
                delta: [10, 0],
                ..Head::p(4)
            }),
            16 + 10
        );
        for n in 5..16 {
            top(Head::p(n));
        }
        // frame_num wraps to 0: FrameNumOffset 16, frame 16 of the stream.
        assert_eq!(top(Head::p(16)), 7 * 8 + 8);
    }

    /// Type 2: twice the frame's place in the stream, less one for
    /// non-reference frames (8.2.1.3).
    #[test]
    fn order_counts_of_type_2_double_the_frame_number() {
        let seq = Seq {
            poc_type: 2,
            ..Seq::default()
        };
        let mut run = Run::new(seq, Pic::default());
        assert_eq!(run.poc(&Head::default()), [0, 0]);
        assert_eq!(run.poc(&Head::p(1)), [2, 2]);
        assert_eq!(run.poc(&non_reference(Head::p(2))), [3, 3]);
        for n in 2..16 {
            assert_eq!(run.poc(&Head::p(n))[0], 2 * n as i32);
        }
        assert_eq!(run.poc(&Head::p(16))[0], 32);
    }

    /// Memory management operations 1 to 6 (8.2.5.4), on four kept frames.
    #[test]
    fn marking_follows_memory_management_operations() {
        let mut run = Run::new(Seq::default(), Pic::default());
        run.feed(&Head::default()).unwrap();
        for n in 1..4 {
            run.feed(&Head::p(n)).unwrap();
        }
        assert_eq!(run.kept(), [(0, Short), (1, Short), (2, Short), (3, Short)]);
        // 1: PicNum 4 - 2 is forgotten.
        run.feed(&adaptive(4, &[Mmco::ForgetShort(1)])).unwrap();
        assert_eq!(run.kept(), [(0, Short), (1, Short), (3, Short), (4, Short)]);
        // 4, then 3: frame 0 becomes long-term 1; 1: frame 1 is forgotten.
        let operations = [
            Mmco::MaxLong(2),
            Mmco::ShortToLong(4, 1),
            Mmco::ForgetShort(3),
        ];
        run.feed(&adaptive(5, &operations)).unwrap();
        assert_eq!(
            run.kept(),
            [(0, Long(1)), (3, Short), (4, Short), (5, Short)]
        );
        // 2: long-term 1 is forgotten.
        run.feed(&adaptive(6, &[Mmco::ForgetLong(1)])).unwrap();
        assert_eq!(run.kept(), [(3, Short), (4, Short), (5, Short), (6, Short)]);
        // 6: the picture itself becomes long-term 0.
        let operations = [Mmco::ForgetShort(3), Mmco::CurrentToLong(0)];
        run.feed(&adaptive(7, &operations)).unwrap();
        assert_eq!(
            run.kept(),
            [(4, Short), (5, Short), (6, Short), (7, Long(0))]
        );
        // A later P slice predicts from it: short-term by PicNum from the
        // highest, then long-term.
        let all = Head {
            num_active: Some(4),
            ..Head::p(8)
        };
        let plan = run.feed(&all).unwrap();
        let list: Vec<_> = plan.slices[0]
            .list0
            .iter()
            .map(|f| (f.frame_num, f.kept))
            .collect();
        assert_eq!(list, [(6, Short), (5, Short), (4, Short), (7, Long(0))]);
        assert_eq!(
            run.kept(),
            [(5, Short), (6, Short), (7, Long(0)), (8, Short)]
        );
        // 5: all forgotten; the picture is frame 0 with order count 0 after.
        let plan = run.feed(&adaptive(9, &[Mmco::ForgetAll])).unwrap();
        assert_eq!(plan.current.poc, [18, 18]);
        assert_eq!(run.kept(), [(0, Short)]);
        let after = Head {
            poc_lsb: 2,
            ..Head::p(1)
        };
        let plan = run.feed(&after).unwrap();
        assert_eq!(plan.current.poc, [2, 2]);
        assert_eq!(plan.refs[0].poc, [0, 0]);
        assert_eq!(plan.slices[0].list0[0].frame_num, 0);
        // 4 with 0: no long-term indices, so 6 is refused.
        let error = run.feed(&adaptive(2, &[Mmco::MaxLong(0), Mmco::CurrentToLong(0)]));
        assert!(error.unwrap_err().to_string().contains("above the maximum"));
    }

    /// RefPicList0 after modifications with idc 0, 1 and 2 (8.2.4.3), from
    /// an IDR picture kept as long-term frame 0.
    #[test]
    fn lists_follow_their_modifications() {
        // Long-term frame 0, short-term frames 1 to 3.
        let kept = || {
            let mut run = Run::new(Seq::default(), Pic::default());
            let long = Head {
                marking: Marking::Idr { long_term: true },
                ..Head::default()
            };
            run.feed(&long).unwrap();
            assert_eq!(run.kept(), [(0, Long(0))]);
            for n in 1..4 {
                run.feed(&Head::p(n)).unwrap();
            }
            run
        };
        let list = |run: &mut Run, head: Head| -> Vec<(u32, Kept)> {
            let plan = run.feed(&head).unwrap();
            plan.slices[0]
                .list0
                .iter()
                .map(|f| (f.frame_num, f.kept))
                .collect()
        };
        // Without modifications: 3, 2, 1 by PicNum, then the long-term one.
        let head = Head {
            num_active: Some(4),
            ..Head::p(4)
        };
        let expected = [(3, Short), (2, Short), (1, Short), (0, Long(0))];
        assert_eq!(list(&mut kept(), head.clone()), expected);
        // idc 0 by 2 to PicNum 2, idc 1 by 1 to PicNum 3, idc 2 to long-term 0.
        let modified = Head {
            modifications: Some(vec![(0, 1), (1, 0), (2, 0)]),
            ..head
        };
        let expected = [(2, Short), (3, Short), (0, Long(0)), (1, Short)];
        assert_eq!(list(&mut kept(), modified), expected);

        // Across the wrap of frame_num: frame 15 has PicNum -1 for frame 1.
        let mut run = Run::new(Seq::default(), Pic::default());
        run.feed(&Head::default()).unwrap();
        for n in 1..16 {
            run.feed(&Head::p(n)).unwrap();
        }
        run.feed(&Head::p(16)).unwrap();
        let back = Head {
            modifications: Some(vec![(0, 1)]),
            ..Head::p(17)
        };
        assert_eq!(list(&mut run, back), [(15, Short)]);
    }

    /// Frames missing from frame_num are made up and kept as short-term
    /// frames (8.2.5.2), whatever the sequence allows; a refresh predicts
    /// from the frame before them.
    #[test]
    fn gaps_in_frame_num_are_filled() {
        let mut run = Run::new(Seq::default(), Pic::default());
        run.feed(&Head::default()).unwrap();
        run.feed(&Head::p(1)).unwrap();
        // Frames 2 and 3 never came; frame 4 predicts from frame 1.
        let refresh = Head {
            modifications: Some(vec![(0, 2)]),
            ..Head::p(4)
        };
        let plan = run.feed(&refresh).unwrap();
        let refs: Vec<_> = plan
            .refs
            .iter()
            .map(|f| (f.frame_num, f.non_existing))
            .collect();
        assert_eq!(refs, [(0, false), (1, false), (2, true), (3, true)]);
        assert_eq!(plan.slices[0].list0[0].frame_num, 1);
        assert!(!plan.slices[0].list0[0].non_existing);
        // Four frames are kept: the window dropped frame 0.
        assert_eq!(run.kept(), [(1, Short), (2, Short), (3, Short), (4, Short)]);
        let surfaces: Vec<usize> = run.stream.kept().iter().map(|f| f.surface).collect();
        let mut unique = surfaces.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), 4, "{surfaces:?}");

        // A gap longer than the frames kept makes only as many frames.
        let mut run = Run::new(Seq::default(), Pic::default());
        run.feed(&Head::default()).unwrap();
        run.feed(&Head::p(1)).unwrap();
        let plan = run.feed(&Head::p(12)).unwrap();
        let refs: Vec<_> = plan
            .refs
            .iter()
            .map(|f| (f.frame_num, f.non_existing))
            .collect();
        assert_eq!(refs, [(8, true), (9, true), (10, true), (11, true)]);

        // With order counts of type 2 the made-up frames have theirs.
        let seq = Seq {
            poc_type: 2,
            gaps: true,
            ..Seq::default()
        };
        let mut run = Run::new(seq, Pic::default());
        run.feed(&Head::default()).unwrap();
        // Predicted from frame 0: the made-up frames sit on surfaces nothing
        // was decoded into.
        let from_0 = Head {
            modifications: Some(vec![(0, 2)]),
            ..Head::p(3)
        };
        let plan = run.feed(&from_0).unwrap();
        let counts: Vec<_> = plan.refs.iter().map(|f| f.poc[0]).collect();
        assert_eq!(counts, [0, 2, 4]);
        assert_eq!(plan.current.poc, [6, 6]);
    }

    /// A sequence that keeps no frames keeps none for VA-API either.
    #[test]
    fn a_sequence_that_keeps_no_frames_lists_none() {
        let seq = Seq {
            refs: 0,
            ..Seq::default()
        };
        let mut run = Run::new(seq, Pic::default());
        run.feed(&Head::default()).unwrap();
        let intra = Head {
            idr: false,
            frame_num: 1,
            poc_lsb: 2,
            marking: Marking::Window,
            ..Head::default()
        };
        let plan = run.feed(&intra).unwrap();
        assert!(plan.refs.is_empty());
        assert!(run.kept().is_empty());
    }

    /// Each refusal of the decoding process by its name; after each, an IDR
    /// picture with its parameter sets decodes, and the frame after it.
    #[test]
    fn refused_frames_leave_a_state_the_next_idr_picture_starts() {
        let seq = Seq::default();
        let pic = Pic::default();
        let idr = Head::default();
        let unit = |head: &Head| head.write(&seq, &pic).0;
        let sets = || vec![seq.sps(), pic.pps()];
        let with_sets = |units: Vec<Vec<u8>>| annex_b(&[sets(), units].concat());
        let after_idr = |frame: Vec<u8>| vec![with_sets(vec![unit(&idr)]), frame];
        let after_p1 = |frame: Vec<u8>| {
            vec![
                with_sets(vec![unit(&idr)]),
                annex_b(&[unit(&Head::p(1))]),
                frame,
            ]
        };
        let mut second = Head {
            first_mb: 4,
            ..idr.clone()
        };
        let other_picture = Head {
            poc_lsb: 2,
            ..second.clone()
        };
        let sei = vec![6, 5, 1, 0x80];
        let mut cases: Vec<(Vec<Vec<u8>>, &str)> = vec![
            (
                vec![with_sets(vec![vec![0x74, 0x80], unit(&idr)])],
                "an MVC or SVC unit",
            ),
            (
                vec![with_sets(vec![vec![0x6e, 0x80], unit(&idr)])],
                "an MVC or SVC unit",
            ),
            (
                vec![with_sets(vec![vec![0x6f, 0x80], unit(&idr)])],
                "an MVC or SVC unit",
            ),
            (vec![with_sets(vec![vec![0x62, 0x80]])], "data partitioning"),
            (
                vec![with_sets(vec![unit(&idr); MAX_SLICES + 1])],
                "more than 256 slices",
            ),
            (
                vec![with_sets(vec![unit(&idr), unit(&other_picture)])],
                "more than one picture",
            ),
            (
                vec![with_sets(vec![unit(&idr), unit(&idr)])],
                "slices out of order",
            ),
            (
                vec![with_sets(vec![unit(&Head::p(1))])],
                "before the first IDR picture",
            ),
            (
                vec![with_sets(vec![sei.clone()])],
                "a frame without a picture",
            ),
            (vec![with_sets(vec![vec![0x85, 0x80]])], "forbidden bit"),
            (
                after_idr(annex_b(&[unit(&Head::p(0))])),
                "two short-term frames with one frame_num",
            ),
            (
                after_idr(annex_b(&[unit(&Head {
                    num_active: Some(2),
                    ..Head::p(1)
                })])),
                "a reference list entry that names no frame",
            ),
            (
                after_idr(annex_b(&[unit(&Head {
                    modifications: Some(vec![(0, 3)]),
                    ..Head::p(1)
                })])),
                "a list modification that names no frame",
            ),
            (
                after_p1(annex_b(&[unit(&adaptive(2, &[Mmco::ForgetShort(5)]))])),
                "a marking that names no short-term frame",
            ),
            (
                after_p1(annex_b(&[unit(&adaptive(2, &[Mmco::ForgetLong(0)]))])),
                "a marking that names no long-term frame",
            ),
            (
                after_p1(annex_b(&[unit(&adaptive(2, &[Mmco::CurrentToLong(0)]))])),
                "a long-term frame index above the maximum",
            ),
            (
                after_p1(annex_b(&[unit(&adaptive(2, &[Mmco::MaxLong(5)]))])),
                "max_long_term_frame_idx_plus1 out of range",
            ),
        ];
        // A new sequence parameter set without an IDR picture.
        let bigger = Seq {
            refs: 5,
            ..seq.clone()
        };
        cases.push((
            vec![
                with_sets(vec![unit(&idr)]),
                annex_b(&[bigger.sps(), pic.pps(), unit(&Head::p(1))]),
            ],
            "a new sequence without an IDR picture",
        ));
        // One frame kept: a long-term IDR picture fills the buffer.
        let one = Seq {
            refs: 1,
            ..seq.clone()
        };
        let long = Head {
            marking: Marking::Idr { long_term: true },
            ..idr.clone()
        };
        let one_frame = |head: &Head| head.write(&one, &pic).0;
        cases.push((
            vec![
                annex_b(&[one.sps(), pic.pps(), one_frame(&long)]),
                annex_b(&[one_frame(&Head::p(1))]),
            ],
            "a buffer full of long-term frames",
        ));
        cases.push((
            vec![
                annex_b(&[one.sps(), pic.pps(), one_frame(&idr)]),
                annex_b(&[one_frame(&adaptive(1, &[]))]),
            ],
            "more reference frames than the sequence keeps",
        ));
        // Sixteen frames kept, and frames 1 to 14 never came: the frame made
        // up for 14, first in the list, sits on a surface nothing was decoded
        // into.
        let sixteen = Seq {
            refs: 16,
            ..seq.clone()
        };
        let sixteen_frame = |head: &Head| head.write(&sixteen, &pic).0;
        cases.push((
            vec![
                annex_b(&[sixteen.sps(), pic.pps(), sixteen_frame(&idr)]),
                annex_b(&[sixteen_frame(&Head::p(15))]),
            ],
            "a P slice that refers to a frame never decoded",
        ));
        // Order counts beyond 32 bits.
        let huge = Seq {
            poc_type: 1,
            cycle: vec![i32::MAX],
            ..seq.clone()
        };
        let huge_frame = |head: &Head| head.write(&huge, &pic).0;
        cases.push((
            vec![
                annex_b(&[huge.sps(), pic.pps(), huge_frame(&idr)]),
                annex_b(&[huge_frame(&Head::p(1))]),
                annex_b(&[huge_frame(&Head::p(2))]),
            ],
            "a picture order count out of range",
        ));
        // Redundant slices only.
        let redundant_pic = Pic {
            redundant: true,
            ..pic.clone()
        };
        second.redundant = 1;
        cases.push((
            vec![annex_b(&[
                seq.sps(),
                redundant_pic.pps(),
                second.write(&seq, &redundant_pic).0,
            ])],
            "a frame without a picture",
        ));

        let mut stream = Stream::default();
        for (frames, what) in &cases {
            let (last, before) = frames.split_last().unwrap();
            for frame in before {
                stream
                    .frame(frame)
                    .unwrap_or_else(|e| panic!("{what}: before: {e}"));
            }
            let error = stream.frame(last).expect_err(what).to_string();
            assert!(error.contains(what), "{what}: {error}");
            // Nothing of the stream before is left.
            assert!(stream.kept().is_empty(), "{what}");
            assert!(
                stream.frame(&annex_b(&[unit(&Head::p(1))])).is_err(),
                "{what}"
            );
            stream.frame(&with_sets(vec![unit(&idr)])).unwrap();
            stream.frame(&annex_b(&[unit(&Head::p(1))])).unwrap();
            stream.reset();
        }
    }

    /// SplitMix64.
    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: usize) -> usize {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let n = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let n = (n ^ (n >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((n ^ (n >> 31)) % limit as u64) as usize
        }
    }

    /// Streams that use what the parser reads: CABAC, weights, list
    /// modifications, every marking, long-term frames, gaps and all three
    /// kinds of order counts.
    fn corpus() -> Vec<Vec<Vec<u8>>> {
        let mut streams = Vec::new();
        for poc_type in 0..3 {
            let seq = Seq {
                poc_type,
                cycle: vec![2, 4, -1],
                log2_poc_lsb: 5,
                refs: 3,
                ..Seq::default()
            };
            let pic = Pic {
                cabac: poc_type != 1,
                weighted: true,
                deblocking: true,
                bottom_present: poc_type == 0,
                extension: Some((
                    true,
                    Some(vec![
                        Some(vec![1, -2, -7]),
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                    ]),
                )),
                ..Pic::default()
            };
            let run = Run::new(seq, pic);
            let heads = [
                Head {
                    marking: Marking::Idr { long_term: true },
                    ..Head::default()
                },
                Head::p(1),
                Head {
                    num_active: Some(2),
                    modifications: Some(vec![(2, 0), (0, 0)]),
                    weights: vec![(Some([3, -4]), Some([1, 2, 3, 4]))],
                    ..Head::p(2)
                },
                adaptive(
                    3,
                    &[
                        Mmco::ForgetShort(1),
                        Mmco::MaxLong(2),
                        Mmco::CurrentToLong(1),
                    ],
                ),
                non_reference(Head::p(4)),
                Head {
                    num_active: Some(3),
                    ..Head::p(6)
                },
                adaptive(7, &[Mmco::ForgetLong(0), Mmco::ShortToLong(0, 0)]),
                adaptive(8, &[Mmco::ForgetAll]),
                Head {
                    poc_lsb: 2,
                    ..Head::p(1)
                },
            ];
            let frames: Vec<Vec<u8>> = heads.iter().map(|head| run.frame(head)).collect();
            // Every frame of these decodes.
            let mut check = Stream::default();
            for (i, frame) in frames.iter().enumerate() {
                check
                    .frame(frame)
                    .unwrap_or_else(|e| panic!("type {poc_type}, frame {i}: {e}"));
            }
            streams.push(frames);
        }
        streams
    }

    /// Damages a frame: random bytes, flipped bits, cut short, or its
    /// headers (the first bytes of its units) altered.
    fn damage_frame(frame: &mut Vec<u8>, random: &mut Random) {
        match random.below(4) {
            0 => {
                let len = 4 + random.below(200);
                *frame = (0..len).map(|_| random.below(256) as u8).collect();
                frame[..4].copy_from_slice(&[0, 0, 0, 1]);
            }
            1 => {
                for _ in 0..1 + random.below(8) {
                    let at = random.below(frame.len());
                    frame[at] ^= 1 << random.below(8);
                }
            }
            2 => frame.truncate(5 + random.below(frame.len() - 4)),
            _ => {
                for _ in 0..1 + random.below(4) {
                    let at = 4 + random.below(frame.len().min(24) - 4);
                    frame[at] = random.below(256) as u8;
                }
            }
        }
    }

    /// Streams with damaged, lost and swapped frames through the decoding
    /// process and the buffers of VA-API: never a panic, everything within
    /// its bounds, and after each stream an IDR picture with its parameter
    /// sets decodes.
    #[test]
    fn damaged_frames_never_panic() {
        let streams = corpus();
        let surfaces: Vec<u32> = (0..17).collect();
        let mut random = Random(7);
        let mut stream = Stream::default();
        let (mut accepted, mut refused) = (0, 0);
        for _ in 0..1000 {
            let frames = &streams[random.below(streams.len())];
            let mut order: Vec<usize> = (0..frames.len()).collect();
            match random.below(4) {
                0 => {
                    let at = random.below(order.len() - 1);
                    order.swap(at, at + 1);
                }
                1 => {
                    order.remove(1 + random.below(order.len() - 1));
                }
                _ => {}
            }
            for i in order {
                let mut frame = frames[i].clone();
                if random.below(3) == 0 {
                    damage_frame(&mut frame, &mut random);
                }
                let Ok(plan) = stream.frame(&frame) else {
                    refused += 1;
                    continue;
                };
                accepted += 1;
                assert!(plan.surfaces <= 17 && plan.refs.len() <= 16);
                assert!(plan.slices.len() <= MAX_SLICES);
                assert!(plan.current.surface < plan.surfaces);
                let held = |f: &Frame| f.surface < plan.surfaces;
                assert!(plan.refs.iter().all(held));
                assert!(plan.refs.iter().all(|f| f.surface != plan.current.surface));
                assert!(stream.kept().len() <= plan.sps.max_num_ref_frames.max(1) as usize);
                va::picture(&plan, &surfaces);
                va::matrix(&plan);
                for planned in &plan.slices {
                    assert!(planned.list0.iter().all(held));
                    assert!(planned.list0.len() <= 16);
                    assert!(planned.nal.end <= plan.units.len());
                    va::slice(planned, &surfaces).unwrap();
                }
            }
            let good = &streams[random.below(streams.len())];
            stream.frame(&good[0]).unwrap();
            stream.frame(&good[1]).unwrap();
        }
        // Both happened often.
        println!("{accepted} frames accepted, {refused} refused");
        assert!(
            accepted > 2000 && refused > 2000,
            "{accepted} accepted, {refused} refused"
        );
    }
}
